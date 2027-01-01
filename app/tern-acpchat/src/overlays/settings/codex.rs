//! Codex's settings (`config.toml`, codex-cli 0.180.0 through codex-acp
//! 2.18.0 and the documentation of 2026-12-30), on pages after its desktop
//! app's.
//!
//! Left out, as a chat in Tern doesn't go by them: `model_reasoning_summary`
//! (the adapter asks for summaries itself on every turn),
//! `plan_mode_reasoning_effort`, `history.persistence`,
//! `hide_agent_reasoning`, `features.prevent_idle_sleep` and `tui`, which only
//! Codex's terminal interface or `codex exec` reads,
//! `features.skill_mcp_dependency_install`, which asks in Codex's own apps
//! alone, and `thread_unload_delay_secs`, which the adapter overrides.
//!
//! Left out, as they stop new chats: `profile`, `approval_policy =
//! "untrusted"` and 0 for `agents.max_concurrent_threads_per_session`; so does
//! a provider nobody defined. The `granular` table of `approval_policy` shows
//! as set in the file.
//!
//! `check_for_update_on_startup` is no chat's either, but Tern goes by it
//! before it updates Codex.

use super::schema::{
	Kind::{Choice, Code, List, Model, Number, Open, Presets, Raw, Switch, Text, Unless, When},
	Names, Number as Bounds, Page, Preset, Section, Setting, Table, set,
};

/// The effort levels; which of them a model has is its own.
const EFFORTS: &[(&str, &str)] = &[
	("low", "effort_low"),
	("medium", "effort_medium"),
	("high", "effort_high"),
	("xhigh", "effort_xhigh"),
	("max", "effort_max"),
	("ultra", "effort_ultra"),
	("persistent", "effort_persistent"),
];

/// Those for a subagent, whose work ends with its task.
const SUBAGENT_EFFORTS: &[(&str, &str)] = &[
	("low", "effort_low"),
	("medium", "effort_medium"),
	("high", "effort_high"),
	("xhigh", "effort_xhigh"),
	("max", "effort_max"),
	("ultra", "effort_ultra"),
];

/// How much of something.
const AMOUNTS: &[(&str, &str)] = &[("low", "low"), ("medium", "medium"), ("high", "high")];

/// The permissions Codex's own apps offer.
const PRESETS: &[Preset] = &[
	Preset {
		id:   "ask_approval",
		sets: &[
			("approval_policy", "on-request"),
			("approvals_reviewer", "user"),
			("sandbox_mode", "workspace-write"),
		],
	},
	Preset {
		id:   "approve_for_me",
		sets: &[
			("approval_policy", "on-request"),
			("approvals_reviewer", "auto_review"),
			("sandbox_mode", "workspace-write"),
		],
	},
	Preset {
		id:   "full_access",
		sets: &[
			("approval_policy", "never"),
			("approvals_reviewer", ""),
			("sandbox_mode", "danger-full-access"),
		],
	},
	Preset {
		id:   "look_only",
		sets: &[
			("approval_policy", "on-request"),
			("approvals_reviewer", "user"),
			("sandbox_mode", "read-only"),
		],
	},
];

/// The key of a file with permission profiles, which take the place of the
/// sandbox's settings; approvals stay as they are set.
const PROFILE: &str = "default_permissions";

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "general",
			group:    "agent",
			aliases:  &["configuration"],
			icon:     "gear",
			docs:     "https://learn.chatgpt.com/docs/config-file/config-advanced#model-reasoning-verbosity-and-limits",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("model", "model", Model),
						set("review_model", "review_model", Model),
					],
				},
				Section {
					id:       "reasoning",
					settings: &[
						set("model_reasoning_effort", "effort", Choice(None, EFFORTS)),
						set(
							"service_tier",
							"speed",
							Choice(None, &[
								("default", "standard"),
								("fast", "fast"),
								("ultrafast", "ultrafast"),
							]),
						),
						set("model_verbosity", "verbosity", Choice(None, AMOUNTS)),
					],
				},
				Section {
					id:       "limits",
					settings: &[
						set(
							"model_auto_compact_token_limit",
							"compact_at",
							Number(Bounds {
								unset: None,
								from:  10_000,
								to:    2_000_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
						set(
							"model_post_turn_compact_threshold_percent",
							"compact_after",
							Number(Bounds {
								unset: Some(0),
								from:  0,
								to:    100,
								step:  5,
								unit:  "percent",
							}),
						),
						set(
							"tool_output_token_limit",
							"tool_output",
							Number(Bounds {
								unset: None,
								from:  1_000,
								to:    100_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
					],
				},
				Section {
					id:       "search",
					settings: &[
						set(
							"web_search",
							"web_search",
							Choice(None, &[
								("disabled", "none"),
								("cached", "cached"),
								("indexed", "indexed"),
								("live", "live"),
							]),
						)
						.risks(&[("live", "live")]),
						set("tools.web_search.context_size", "search_detail", Choice(None, AMOUNTS)),
						set("tools.web_search.allowed_domains", "search_sites", List)
							.like("docs.python.org"),
					],
				},
				Section {
					id:       "tools",
					settings: &[
						set("tools.update_plan.enabled", "checklist", Switch(false)),
						set("tools.experimental_request_user_input.enabled", "questions", Switch(true)),
						set("features.image_generation", "images", Switch(true)),
						set("features.view_image", "view_images", Switch(true)),
					],
				},
				Section {
					id:       "experimental",
					settings: &[
						set("features.login_shell_package_path", "shell_tools", Switch(false)),
						set("features.network_proxy", "network_proxy", Switch(false)),
						set("features.respect_system_proxy", "system_proxy", Switch(false)).users(),
					],
				},
			],
		},
		Page {
			id:       "personal",
			group:    "agent",
			aliases:  &[],
			icon:     "user",
			docs:     "https://learn.chatgpt.com/docs/customization/memories#configure-local-memories",
			sections: &[
				Section {
					id:       "instructions",
					settings: &[
						set("developer_instructions", "instructions", Text)
							.like("Answer in Chinese, briefly"),
						set("personality", "no_personality", When("none")),
						set(
							"project_doc_max_bytes",
							"doc_size",
							Number(Bounds {
								unset: Some(32_768),
								from:  1_024,
								to:    1_048_576,
								step:  1_024,
								unit:  "bytes",
							}),
						),
						set("project_doc_fallback_filenames", "doc_names", List).like("CLAUDE.md"),
					],
				},
				Section {
					id:       "memory",
					settings: &[
						set("features.memories", "memories", Switch(false)),
						set("memories.use_memories", "use_memories", Switch(true)),
						set("memories.generate_memories", "make_memories", Switch(true)),
						set("memories.disable_on_external_context", "tool_memories", Unless("true")),
						set(
							"memories.max_unused_days",
							"forget",
							Number(Bounds {
								unset: Some(30),
								from:  0,
								to:    365,
								step:  5,
								unit:  "days",
							}),
						),
						set(
							"memories.min_rate_limit_remaining_percent",
							"memory_pause",
							Number(Bounds {
								unset: Some(25),
								from:  0,
								to:    100,
								step:  5,
								unit:  "percent",
							}),
						),
						set("memories.extract_model", "memory_model", Model),
						set("memories.consolidation_model", "memory_merge", Model),
					],
				},
			],
		},
		Page {
			id:       "environment",
			group:    "agent",
			aliases:  &[],
			icon:     "terminal",
			docs:     "https://learn.chatgpt.com/docs/config-file/config-advanced#shell-environment-policy",
			sections: &[Section {
				id:       "",
				settings: &[
					set(
						"shell_environment_policy.inherit",
						"inherit",
						Choice(Some("all"), &[
							("all", "all_variables"),
							("core", "core_variables"),
							("none", "no_variables"),
						]),
					),
					set("shell_environment_policy.ignore_default_excludes", "hide_secrets", When("false")),
					set("allow_login_shell", "login_shell", Switch(true)),
					set("shell_environment_policy.filters", "filters", Raw),
					set("shell_environment_policy.set.*", "env", Code).like("NODE_ENV=development"),
				],
			}],
		},
		Page {
			id:       "permissions",
			group:    "security",
			aliases:  &[],
			icon:     "shield",
			docs:     "https://learn.chatgpt.com/docs/agent-approvals-security#sandbox-and-approvals",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("", "preset", Presets(PRESETS))
							.cards()
							.tones(&[
								("ask_approval", "ok"),
								("approve_for_me", "accent"),
								("full_access", "bad"),
								("look_only", "ok"),
							])
							.metas(&[
								("ask_approval", "on-request · user · workspace"),
								("approve_for_me", "on-request · auto · workspace"),
								("full_access", "never · full-access"),
								("look_only", "on-request · read-only"),
							])
							.risks(&[("full_access", "full")])
							.unless_beside(PROFILE, "profile"),
						set(
							"approval_policy",
							"approvals",
							Choice(None, &[("on-request", "on_request"), ("never", "never")]),
						)
						.risks(&[("never", "never")]),
						set(
							"approvals_reviewer",
							"reviewer",
							Choice(None, &[("user", "you"), ("auto_review", "reviewer")]),
						),
						set(
							"sandbox_mode",
							"sandbox",
							Choice(None, &[
								("read-only", "read_only"),
								("workspace-write", "workspace"),
								("danger-full-access", "full"),
							]),
						)
						.risks(&[("danger-full-access", "unconfined")])
						.unless_beside(PROFILE, "profile"),
					],
				},
				Section {
					id:       "workspace",
					settings: &[
						set("sandbox_workspace_write.network_access", "sandbox_network", Switch(false))
							.risks(&[("true", "network")])
							.unless_beside(PROFILE, "profile"),
						set("sandbox_workspace_write.exclude_tmpdir_env_var", "tmpdir", Unless("true"))
							.unless_beside(PROFILE, "profile"),
						set("sandbox_workspace_write.exclude_slash_tmp", "tmp", Unless("true"))
							.unless_beside(PROFILE, "profile"),
						set("sandbox_workspace_write.writable_roots", "roots", List)
							.like("~/notes")
							.unless_beside(PROFILE, "profile"),
					],
				},
				Section {
					id:       "review",
					settings: &[
						set("auto_review.policy", "review_rules", Raw),
						set(
							"auto_review.timeout_ms",
							"review_time",
							Number(Bounds {
								unset: Some(90_000),
								from:  0,
								to:    3_600_000,
								step:  1_000,
								unit:  "ms",
							}),
						),
					],
				},
				Section {
					id:       "profiles",
					settings: &[
						// Not a choice: without one, a file with profiles of its own
						// starts no chat, and neither does the name of a missing one.
						set(PROFILE, "profile", Raw),
						set(
							"projects.*.trust_level",
							"trust",
							Choice(None, &[("trusted", "trusted"), ("untrusted", "untrusted")]),
						)
						.segmented()
						.tones(&[("trusted", "ok"), ("untrusted", "warn")])
						.each(Names::Folders)
						.like("/Users/me/project=untrusted")
						.users(),
					],
				},
			],
		},
		Page {
			id:       "agents",
			group:    "capabilities",
			aliases:  &[],
			icon:     "workflow",
			docs:     "https://learn.chatgpt.com/docs/agent-configuration/subagents#global-settings",
			sections: &[
				Section {
					id:       "subagents",
					settings: &[
						set("agents.enabled", "subagents", Switch(true)),
						set(
							"agents.max_concurrent_threads_per_session",
							"threads",
							Number(Bounds { unset: None, from: 1, to: 64, step: 1, unit: "" }),
						),
						set("agents.default_subagent_model", "subagent_model", Model),
						set(
							"agents.default_subagent_reasoning_effort",
							"subagent_effort",
							Choice(None, SUBAGENT_EFFORTS),
						),
					],
				},
				Section {
					id:       "goals",
					settings: &[
						set("features.goals", "goals", Switch(true)),
						set(
							"goals.max_goal_token_budget",
							"goal_budget",
							Number(Bounds {
								unset: None,
								from:  1_000,
								to:    1_000_000_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
					],
				},
			],
		},
		Page {
			id:       "plugins",
			group:    "capabilities",
			aliases:  &["skills"],
			icon:     "puzzle",
			docs:     "https://learn.chatgpt.com/docs/plugins",
			sections: &[
				Section {
					id:       "plugins",
					settings: &[
						set("features.plugins", "plugins_on", Switch(true)),
						set("marketplaces", "marketplaces", Raw),
						set("plugins.*.enabled", "plugins", Switch(true)).like("github@openai-curated"),
					],
				},
				Section {
					id:       "apps",
					settings: &[
						set("features.apps", "apps_on", Switch(true)),
						set(
							"apps._default.default_tools_approval_mode",
							"app_tools",
							Choice(Some("auto"), &[
								("auto", "app_auto"),
								("writes", "app_writes"),
								("prompt", "app_prompt"),
								("approve", "app_approve"),
							]),
						)
						.risks(&[("approve", "apps")]),
						set("apps._default.destructive_enabled", "app_destructive", Switch(true)),
						set("apps._default.open_world_enabled", "app_open", Switch(true)),
						set("apps", "apps", Raw),
					],
				},
				Section {
					id:       "skills",
					settings: &[
						set("skills.include_instructions", "skills_told", Switch(true)),
						set("skills.bundled.enabled", "skills_bundled", Switch(true)),
						set("skills.config", "skills", Raw).users(),
					],
				},
				Section {
					id:       "hooks",
					settings: &[
						set("features.hooks", "hooks_on", Switch(true)).risks(&[("false", "hooks")]),
						set("hooks", "hooks", Raw),
						set("notify", "notify", Raw).users(),
					],
				},
			],
		},
		Page {
			id:       "providers",
			group:    "system",
			aliases:  &[],
			icon:     "globe",
			docs:     "https://learn.chatgpt.com/docs/config-file/config-advanced#custom-model-providers",
			sections: &[
				Section {
					id:       "providers",
					settings: &[
						set(
							"model_provider",
							"provider",
							Open(&[
								("openai", "openai"),
								("ollama", "ollama"),
								("lmstudio", "lmstudio"),
								("amazon-bedrock", "bedrock"),
								("amazon-bedrock-runtime", "bedrock_runtime"),
								("gcp", "vertex"),
							]),
						)
						.named_in("model_providers")
						.users(),
						set("openai_base_url", "address", Code)
							.like("https://gateway.example.com/v1")
							.users(),
						set(
							"model_context_window",
							"window",
							Number(Bounds {
								unset: None,
								from:  8_000,
								to:    4_000_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
						set("model_providers", "providers", Raw).users(),
					],
				},
				Section {
					id:       "privacy",
					settings: &[
						set(
							"analytics.enabled",
							"telemetry",
							Choice(None, &[("true", "on"), ("false", "off")]),
						)
						.users(),
						set("feedback.enabled", "feedback", Switch(true)).users(),
						set("otel", "otel", Raw).users(),
						set("otel.log_user_prompt", "log_prompts", Switch(false))
							.risks(&[("true", "prompts")])
							.users(),
					],
				},
			],
		},
	],
	mcp_group:       "capabilities",
	mcp_settings:    &[],
	instructions_on: "personal",
	scope_notes:     &[],
	updates:         UPDATES,
	// Two names of one key in a table, and Codex reads none of it.
	older:           &[
		("agents.max_threads", "agents.max_concurrent_threads_per_session"),
		(
			"memories.no_memories_if_mcp_or_web_search",
			"memories.disable_on_external_context",
		),
	],
};

const UPDATES: &[Setting] = &[set("check_for_update_on_startup", "updates", Switch(true)).users()];
