//! Pi Coding Agent's settings (`~/.pi/agent/settings.json` and
//! `.pi/settings.json`), organized around Pi's lightweight model, thinking,
//! queue/steering, compaction/retry, and packages workflow.

use super::schema::{
	Kind::{Choice, Code, List, Model, Number, Raw, Switch},
	Names, Number as Bounds, Page, Section, Table, set,
};

const THINKING: &[(&str, &str)] = &[
	("off", "off"),
	("minimal", "minimal"),
	("low", "low"),
	("medium", "medium"),
	("high", "high"),
	("xhigh", "xhigh"),
	("max", "max"),
];

const QUEUE_MODES: &[(&str, &str)] = &[("one-at-a-time", "one_at_a_time"), ("all", "all")];

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "model",
			group:    "core",
			aliases:  &["models"],
			icon:     "brain",
			docs:     "https://pi.dev/docs/settings",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("defaultProvider", "provider", Code).like("anthropic"),
						set("defaultModel", "model", Model).like("anthropic/claude-sonnet-4-5"),
						set("enabledModels", "enabled_models", List).like("anthropic/claude-*"),
					],
				},
				Section {
					id:       "thinking",
					settings: &[
						set("defaultThinkingLevel", "thinking", Choice(Some("medium"), THINKING)),
						set("hideThinkingBlock", "hide_thinking", Switch(false)),
						set("modelThinkingLevels.*", "model_thinking", Choice(None, THINKING))
							.each(Names::Models)
							.like("anthropic/claude-sonnet-4-5=high"),
					],
				},
			],
		},
		Page {
			id:       "workflow",
			group:    "core",
			aliases:  &["queue"],
			icon:     "sliders",
			docs:     "https://pi.dev/docs/settings",
			sections: &[Section {
				id:       "",
				settings: &[
					set("steeringMode", "steering", Choice(Some("one-at-a-time"), QUEUE_MODES))
						.segmented(),
					set("followUpMode", "followup", Choice(Some("one-at-a-time"), QUEUE_MODES))
						.segmented(),
				],
			}],
		},
		Page {
			id:       "context",
			group:    "core",
			aliases:  &["compaction"],
			icon:     "context",
			docs:     "https://pi.dev/docs/settings",
			sections: &[
				Section {
					id:       "compaction",
					settings: &[
						set("compaction.enabled", "compact", Switch(true)),
						set(
							"compaction.reserveTokens",
							"reserve",
							Number(Bounds {
								unset: Some(16_384),
								from:  1_000,
								to:    200_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
						set(
							"compaction.keepRecentTokens",
							"keep_recent",
							Number(Bounds {
								unset: Some(20_000),
								from:  1_000,
								to:    200_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
					],
				},
				Section {
					id:       "retry",
					settings: &[
						set(
							"retry.maxAttempts",
							"retry_attempts",
							Number(Bounds { unset: Some(3), from: 0, to: 10, step: 1, unit: "" }),
						),
						set(
							"retry.backoffMs",
							"retry_backoff",
							Number(Bounds {
								unset: Some(1_000),
								from:  100,
								to:    30_000,
								step:  100,
								unit:  "ms",
							}),
						),
					],
				},
			],
		},
		Page {
			id:       "packages",
			group:    "extensions",
			aliases:  &["extensions", "skills"],
			icon:     "extension",
			docs:     "https://pi.dev/docs/settings",
			sections: &[
				Section {
					id:       "",
					settings: &[set("packages", "packages", List).like("npm:pi-web-access")],
				},
				Section {
					id:       "skills",
					settings: &[
						set("skills.enableSkillCommands", "skill_commands", Switch(true)),
						set("skills.loadPaths", "skill_paths", List).like("./custom-skills"),
						set("skills", "skills_raw", Raw),
					],
				},
			],
		},
	],
	mcp_group:       "",
	mcp_settings:    &[],
	instructions_on: "context",
	scope_notes:     &[],
	updates:         &[],
	older:           &[],
};
