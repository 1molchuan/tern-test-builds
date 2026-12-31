//! Antigravity's settings (`settings.json` of its CLI, 1.6.4, its schema and
//! the documentation of 2026-12-30), on pages after its desktop app's. There
//! is one file, for all projects.
//!
//! `agy acp` reads little of it. Left out, as a chat in Tern doesn't go by
//! them:
//!
//! - `agentMode`: a session starts in its default mode whatever this says, and
//!   the mode is an option of the session.
//! - `artifactReviewPolicy`, `queuedMessages` and `sandboxProxy`: the ACP
//!   server doesn't take them over.
//! - `orchestrator`: only the terminal interface and `agy -p` read which models
//!   it pairs.
//! - `customModelsConfig`: a session doesn't offer the models in it.
//! - `trustedWorkspaces`: the terminal interface asks and keeps the list.
//! - What only the terminal interface draws or does: colors, verbosity,
//!   notifications, voice, its editor, status line and title.
//!
//! Hooks, MCP servers and plugins have files of their own, telemetry is kept
//! with the account, and what turns updates off is a variable of the
//! environment (`AGY_CLI_DISABLE_AUTO_UPDATE`), which this file can't hold.

use super::schema::{
	Kind::{Choice, Code, Raw, Rules, Switch, Text},
	Page, Section, Table, set,
};

pub(super) const TABLE: Table = Table {
	pages:   &[
		Page {
			id:       "models",
			icon:     "brain",
			docs:     "https://antigravity.google/docs/models",
			sections: &[Section {
				id:       "",
				settings: &[
					// Saved by its name, not the id a session has for it; Tern finds
					// the model it means.
					set("model", "model", Text).like("Gemini 4 Neon (High)"),
					set("useG1Credits", "overage", Switch(false)).risks(&[("true", "overage")]),
				],
			}],
		},
		Page {
			id:       "permissions",
			icon:     "shield",
			docs:
				"https://antigravity.google/docs/permissions?tab=cli#cli-fine-grained-permissions",
			sections: &[Section {
				id:       "",
				settings: &[
					set(
						"toolPermission",
						"tool_permission",
						Choice(Some("request-review"), &[
							("request-review", "request_review"),
							("proceed-in-sandbox", "sandbox_proceed"),
							("always-proceed", "always_proceed"),
							("strict", "strict"),
						]),
					)
					.risks(&[("always-proceed", "always_proceed")]),
					set(
						"",
						"rules",
						Rules(&[
							("permissions.deny", "deny"),
							("permissions.ask", "ask"),
							("permissions.allow", "allow"),
						]),
					)
					.like("command(git status)"),
				],
			}],
		},
		Page {
			id:       "sandbox",
			icon:     "lock",
			docs:     "https://antigravity.google/docs/sandbox?tab=cli",
			sections: &[Section {
				id:       "",
				settings: &[
					set("enableTerminalSandbox", "sandbox_mode", Switch(false)),
					set("allowNonWorkspaceAccess", "outside_access", Switch(false))
						.risks(&[("true", "outside_access")]),
				],
			}],
		},
		Page {
			id:       "account",
			icon:     "user",
			docs:     "https://antigravity.google/docs/ide/extensions/acp#authentication",
			sections: &[
				Section {
					id:       "",
					// No switch: without the key in its environment the agent
					// doesn't start.
					settings: &[set("modelProvider", "provider", Raw)],
				},
				Section {
					id:       "cloud",
					settings: &[
						set("gcp.project", "project", Code).like("my-project-123"),
						set(
							"gcp.location",
							"location",
							Choice(None, &[("global", "global"), ("us", "us"), ("eu", "eu")]),
						),
					],
				},
			],
		},
	],
	older:   &[],
	updates: &[],
};
