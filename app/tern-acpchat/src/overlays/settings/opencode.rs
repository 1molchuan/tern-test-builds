//! `OpenCode`'s settings (`opencode.json`, the keys of 2.x; 2.4.0 to 2.7.0 and
//! the documentation of 2026-12-30), on pages after its desktop app's and its
//! documentation's. What a file has under the keys of 1.x is left to it: a
//! newer entry takes the place of the whole older one.
//!
//! Left out, as nothing in 2.x reads them: `share` (sharing was removed),
//! `lsp`, `username` and `enterprise`. `small_model` is the old name of
//! `agents.title.model`. Accepting every permission request is a setting of
//! each client's own (`cli.json`), not of these files. Of `experimental`, what
//! only `OpenCode`'s own apps show (`model_speeds`, which comes and goes
//! between versions too) and what a chat was never seen to use
//! (`home_memory`, `project_overlay`).

use super::schema::{
	Kind::{Choice, Code, Grants, List, Model, Number, Open, Raw, Switch, Unless},
	Names, Number as Bounds, Page, Section, Setting, Table, set,
};

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "models",
			group:    "models",
			aliases:  &[],
			icon:     "cpu",
			docs:     "https://opencode.ai/docs/models/",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("model", "model", Model).like("openai/gpt-5.5"),
						set("providers", "providers", Raw),
					],
				},
				Section {
					id:       "cache",
					settings: &[set("warming", "warming", Switch(false)).risks(&[("true", "warming")])],
				},
			],
		},
		Page {
			id:       "roles",
			group:    "models",
			aliases:  &[],
			icon:     "users",
			docs:     "https://opencode.ai/docs/agents/",
			sections: &[
				Section {
					id:       "primary",
					settings: &[
						set("default_agent", "agent", Open(&[("build", "build"), ("plan", "plan")])),
						set("agents.build.model", "build", Model).like("openai/gpt-5.5#high"),
						set("agents.plan.model", "plan", Model).like("openai/gpt-5.5#high"),
					],
				},
				Section {
					id:       "subagents",
					settings: &[
						set("agents.general.model", "general", Model).like("openai/gpt-5.5#high"),
						set("agents.explore.model", "explore", Model).like("openai/gpt-5.5#low"),
					],
				},
				Section {
					id:       "background",
					settings: &[
						set("agents.title.model", "title", Model).like("openai/gpt-5.5#low"),
						set("agents.compaction.model", "compaction_model", Model)
							.like("openai/gpt-5.5#low"),
					],
				},
				Section {
					id:       "custom",
					settings: &[
						set("agents", "agents", Raw),
						// Without Build, which takes the place of a default that is
						// none.
						set("agents.*.disabled", "offered", Unless("true"))
							.each(Names::Known(&["plan", "general", "explore"])),
					],
				},
			],
		},
		Page {
			id:       "permissions",
			group:    "safety",
			aliases:  &[],
			icon:     "shield",
			docs:     "https://opencode.ai/docs/permissions/",
			sections: &[Section {
				id:       "",
				settings: &[
					set("permissions", "rules", Grants).like("shell git push * ask"),
					// Like the rules, but without "ask", so no `Grants`.
					set("policies", "policies", Raw),
				],
			}],
		},
		Page {
			id:       "tools",
			group:    "safety",
			aliases:  &[],
			icon:     "hammer",
			docs:     "https://opencode.ai/docs/tools/",
			sections: &[
				Section {
					id:       "web",
					// `websearch: false` turns it off, which this key can't say.
					settings: &[set(
						"websearch.provider",
						"search",
						Open(&[
							("random", "random"),
							("exa", "exa"),
							("firecrawl", "firecrawl"),
							("parallel", "parallel"),
							("tavily", "tavily"),
							("tinyfish", "tinyfish"),
						]),
					)],
				},
				Section {
					id:       "commands",
					settings: &[set("shell", "shell", Code).like("/bin/zsh")],
				},
				Section {
					id:       "results",
					settings: &[
						set(
							"tool_output.max_lines",
							"lines",
							Number(Bounds {
								unset: Some(2_000),
								from:  100,
								to:    100_000,
								step:  100,
								unit:  "lines",
							}),
						),
						set(
							"tool_output.max_bytes",
							"bytes",
							Number(Bounds {
								unset: Some(51_200),
								from:  1_024,
								to:    10_485_760,
								step:  1_024,
								unit:  "bytes",
							}),
						),
						set("media.image.auto_resize", "images", Switch(true)),
					],
				},
				Section {
					id:       "schedules",
					settings: &[
						set("automations", "automations", Switch(true)),
						set("timezone", "timezone", Code).like("Asia/Shanghai"),
					],
				},
			],
		},
		Page {
			id:       "changes",
			group:    "safety",
			aliases:  &[],
			icon:     "diff",
			docs:     "https://opencode.ai/docs/snapshots/",
			sections: &[
				Section {
					id:       "edits",
					settings: &[
						set("formatter", "formatter", Switch(false)),
						set("snapshots", "snapshots", Switch(true)).risks(&[("false", "snapshots")]),
					],
				},
				Section {
					id:       "folders",
					settings: &[
						set("worktree.directory", "worktrees", Code).like("../worktrees"),
						set("watcher.ignore", "unwatched", List).like("dist/**"),
					],
				},
			],
		},
		Page {
			id:       "context",
			group:    "safety",
			aliases:  &[],
			icon:     "context",
			docs:     "https://opencode.ai/docs/compaction/",
			sections: &[
				Section {
					id:       "compaction",
					settings: &[
						set("compaction.auto", "compact", Switch(true)),
						set("compaction.background", "compact_ahead", Switch(true)),
						// A typed count would be written as text, which it isn't.
						set(
							"compaction.buffer",
							"room",
							Choice(Some("15%"), &[
								("10%", "p10"),
								("15%", "p15"),
								("20%", "p20"),
								("30%", "p30"),
								("40%", "p40"),
								("50%", "p50"),
							]),
						),
						set(
							"compaction.keep.tokens",
							"recent",
							Number(Bounds {
								unset: Some(15_000),
								from:  0,
								to:    100_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
					],
				},
				Section {
					id:       "",
					settings: &[
						set("instructions", "instructions", List).like("docs/guidelines/*.md"),
						set("references.*", "references", Code).like("docs=../product-docs"),
					],
				},
			],
		},
		Page {
			id:       "extensions",
			group:    "capabilities",
			aliases:  &["experimental"],
			icon:     "extension",
			docs:     "https://opencode.ai/docs/plugins/",
			sections: &[
				Section {
					id:       "",
					settings: &[set("plugins", "plugins", List).like("opencode-acme-plugin")],
				},
				Section {
					id:       "skills",
					settings: &[
						set("commands", "commands", Raw),
						set("skills", "skills", List).like("./team-skills"),
					],
				},
				Section {
					id:       "features",
					settings: &[
						set("experimental.todo", "todo", Switch(false)),
						// One until 2.6, then two.
						set(
							"experimental.subagent_depth",
							"depth",
							Number(Bounds { unset: None, from: 0, to: 10, step: 1, unit: "" }),
						),
						set("experimental.sqlite_fts", "past", Switch(false)),
						set("experimental.image_generate", "pictures", Switch(true)),
						set("experimental.video_generate", "videos", Switch(true)),
						set(
							"experimental.location_idle_timeout",
							"idle",
							Choice(Some("60 minutes"), &[
								("60 minutes", "hour"),
								("4 hours", "hours4"),
								("24 hours", "hours24"),
								("false", "loaded"),
							]),
						),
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
	// Version 1 of its settings, which 2.x still translates.
	older:           &[
		("agent.*", "agents.*"),
		("mode.*", "agents.*"),
		("small_model", "agents.title"),
		("provider.*", "providers.*"),
		("reference.*", "references.*"),
		("command.*", "commands.*"),
		("permission", "permissions"),
		("tools", "permissions"),
		("plugin", "plugins"),
		("snapshot", "snapshots"),
		("attachment", "media"),
		("autoupdate", "update"),
		("compaction.reserved", "compaction.buffer"),
		("compaction.preserve_recent_tokens", "compaction.keep.tokens"),
	],
};

const MCP: &[Setting] = &[set(
	"mcp.timeout.startup",
	"startup",
	Number(Bounds { unset: Some(30_000), from: 1_000, to: 600_000, step: 1_000, unit: "ms" }),
)];

/// Read by its terminal interface, and by Tern before it updates the CLI.
const UPDATES: &[Setting] = &[set(
	"update",
	"updates",
	Choice(None, &[("disable", "off"), ("notify", "notify"), ("auto", "automatic")]),
)
.users()];
