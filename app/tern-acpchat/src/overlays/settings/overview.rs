//! Agent Overview dashboard, compact header scope bar, and sidebar status
//! footer for `/settings`.

use std::path::Path;

use jiff::Timestamp;
use serde_json::Value;
use stencil_acp::{
	config::{self, Scope},
	ext::{LimitStatus, QuotaMeter, QuotaStatus},
};
use stencil_i18n::tr;
use tern_sdk::{Node, ui};

use super::{KEY, SCOPE, Settings, Tab, schema::Words};
use crate::{
	msg::Msg,
	overlay::{Action, msg},
	overlays::panel::{reset, short},
};

/// One clickable summary tile on the Overview page.
struct Tile {
	page:  &'static str,
	label: String,
	value: String,
	note:  String,
	tone:  Option<&'static str>,
}

/// Live account, plan, quota and version context supplied by the chat.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
	/// Account label or email.
	pub account:         Option<String>,
	/// Active plan name (e.g. `"ChatGPT Pro"`, `"Google AI Ultra"`).
	pub plan:            Option<String>,
	/// Latest non-prompting quota reading.
	pub quota:           Option<QuotaStatus>,
	/// Whether the agent supports non-prompting quota refreshes.
	pub refreshes_quota: bool,
	/// Whether a quota refresh is currently in flight.
	pub loading_quota:   bool,
	/// Agent version installed.
	pub version:         Option<String>,
}

fn used_fraction(meter: &QuotaMeter) -> Option<f64> {
	meter.used_percent.map(|p| p / 100.0).or_else(|| {
		let limit = meter.limit.filter(|l| *l > 0.0)?;
		meter
			.used
			.or_else(|| Some(limit - meter.remaining?))
			.map(|used| used / limit)
	})
}

fn window_label(iso: &str) -> String {
	match iso {
		"PT5H" => tr!("overlays_usage.five_hours").into_owned(),
		"P1D" | "PT24H" => tr!("overlays_usage.day").into_owned(),
		"P7D" | "P1W" => tr!("overlays_usage.week").into_owned(),
		"P1M" | "P30D" => tr!("overlays_usage.month").into_owned(),
		_ => iso.trim_start_matches(['P', 'T']).to_lowercase(),
	}
}

fn first_meter(quota: Option<&QuotaStatus>) -> Option<(f64, &'static str)> {
	let meter = quota?.pools.iter().flat_map(|p| p.meters.iter()).next()?;
	let used = used_fraction(meter)?;
	let left = ((1.0 - used) * 100.0).clamp(0.0, 100.0).floor();
	let tone = if meter.status == Some(LimitStatus::Rejected) || used >= 1.0 {
		"bad"
	} else if meter.status == Some(LimitStatus::Warning) || used >= 0.8 {
		"warn"
	} else {
		"ok"
	};
	Some((left, tone))
}

fn surface_tone(tone: &str) -> &'static str {
	match tone {
		"ok" => "success",
		"warn" => "warning",
		"bad" => "error",
		"muted" => "muted",
		_ => "neutral",
	}
}

fn count_list(value: Option<&Value>) -> usize {
	value.and_then(Value::as_array).map_or(0, Vec::len)
}

impl Settings {
	/// Effective string value of `key` across files (later scopes override).
	pub(super) fn effective(&self, key: &str) -> Option<&Value> {
		let path: Vec<&str> = key.split('.').collect();
		self
			.files
			.iter()
			.rev()
			.find_map(|held| config::get(&held.values, &path))
	}

	/// Total MCP servers across all listed files.
	fn mcp_count(&self) -> (usize, usize) {
		let mut total = 0;
		let mut on = 0;
		for listed in &self.servers {
			total += listed.found.len();
			on += listed.found.iter().filter(|s| s.on).count();
		}
		(on, total)
	}

	/// Existing instructions files count.
	fn instructions_present(&self) -> Vec<String> {
		self
			.instructions
			.iter()
			.filter(|file| file.path.is_file())
			.filter_map(|file| {
				file
					.path
					.file_name()
					.map(|name| name.to_string_lossy().into_owned())
			})
			.collect()
	}

	/// Compact header scope bar (`slot: "head"`) for Own & Mcp pages.
	pub(super) fn scope_bar(&self, page: Tab) -> Option<Node<Msg>> {
		let (scopes, path, note): (Vec<Scope>, &Path, Option<String>) = match page {
			Tab::Own(own) => {
				let scopes = self.scopes(own);
				let held = self.held(self.scope)?;
				let note = self.table.and_then(|(table, words)| {
					let id = table.scope_note(self.scope)?;
					words.get(&format!("note_{id}"))
				});
				(scopes, &held.file.path, note)
			},
			Tab::Mcp => {
				let mut scopes: Vec<Scope> = self
					.servers
					.iter()
					.map(|listed| listed.source.scope)
					.collect();
				scopes.dedup();
				let to = self.adds_to()?;
				let note = self.table.and_then(|(table, words)| {
					let id = table.scope_note(to.source.scope)?;
					words.get(&format!("note_{id}"))
				});
				(scopes, &to.source.path, note)
			},
			_ => return None,
		};
		let words = Words("settings");
		let active_scope = match page {
			Tab::Mcp => self.adds_to()?.source.scope,
			_ => self.scope,
		};
		let mut row = ui::row()
			.key("scope-row")
			.role("acp.settings.scope-row")
			.align("center");
		if scopes.len() > 1 {
			let tabs: Vec<Node<Msg>> = scopes
				.into_iter()
				.map(|scope| {
					let on = scope == active_scope;
					ui::button(words.name("s", scope.id()))
						.key(scope.id())
						.role("acp.settings.scope-tab")
						.prop("state", if on { "on" } else { "off" })
						.on_click(msg(
							KEY,
							Action::Setting(SCOPE.to_owned(), Value::String(scope.id().to_owned())),
						))
						.into()
				})
				.collect();
			row = row.child(
				ui::row()
					.key("scope-tabs")
					.role("acp.settings.scope-tabs")
					.children(tabs),
			);
		}
		row = row.child(
			ui::text(short(path))
				.key("scope-path")
				.role("acp.settings.scope-path")
				.truncate("middle"),
		);
		if self.opens && !matches!(page, Tab::Mcp) {
			row = row.child(
				ui::button(tr!("settings.open_file"))
					.key("scope-open")
					.role("acp.settings.scope-open")
					.on_click(msg(KEY, Action::Activate(active_scope.id().to_owned()))),
			);
		}
		let mut bar = ui::col()
			.key("scope-bar")
			.prop("slot", "head")
			.role("acp.settings.scope")
			.child(row);
		if let Some(note) = note {
			bar = bar.child(
				ui::text(note)
					.key("scope-note")
					.role("acp.settings.scope-note")
					.wrap("word"),
			);
		}
		Some(bar.into())
	}

	/// Sidebar footer showing live account/plan/quota or version.
	pub(super) fn nav_footer(&self) -> Option<Node<Msg>> {
		if !self.has_overview() {
			return None;
		}
		let snap = &self.snapshot;
		let (text, tone) = match (snap.plan.as_deref(), first_meter(snap.quota.as_ref())) {
			(Some(plan), Some((left, tone))) => (format!("{plan} · {left:.0}%"), tone),
			(Some(plan), None) => (plan.to_owned(), "ok"),
			(None, Some((left, tone))) => (tr!("settings.left_pct", percent = left as u64), tone),
			(None, None) => {
				if let Some(account) = &snap.account {
					(account.clone(), "ok")
				} else {
					let version = self.update.version.as_deref().or(snap.version.as_deref())?;
					(format!("v{version}"), "muted")
				}
			},
		};
		Some(
			ui::row()
				.key("nav-foot")
				.prop("slot", "nav-foot")
				.role("acp.settings.foot")
				.on_click(msg(KEY, Action::Act("page:overview".into())))
				.child(
					ui::text(ui::span(""))
						.key("dot")
						.role("acp.settings.foot-dot")
						.tone(surface_tone(tone)),
				)
				.child(ui::text(text).key("txt").truncate("end"))
				.into(),
		)
	}

	/// Overview hero card (`slot: "section:hero"`).
	pub(super) fn hero_card(&self) -> Node<Msg> {
		let snap = &self.snapshot;
		let title = snap.plan.clone().unwrap_or_else(|| self.agent.clone());
		let mut meta_parts = Vec::new();
		if let Some(account) = snap.account.as_deref().filter(|a| *a != title) {
			meta_parts.push(account.to_owned());
		}
		if let Some(version) = self.update.version.as_deref().or(snap.version.as_deref()) {
			meta_parts.push(format!("{} {version}", self.agent));
		}
		let mut acts: Vec<Node<Msg>> = Vec::new();
		if snap.refreshes_quota && !snap.loading_quota {
			acts.push(
				ui::button(tr!("overlays_panel.refresh"))
					.key("refresh")
					.role("acp.settings.scope-open")
					.on_click(msg(KEY, Action::Act("refresh-quota".into())))
					.into(),
			);
		}
		if self.update.by.is_some() && !self.update.running {
			acts.push(
				ui::button(tr!("settings.check"))
					.key("check-update")
					.role("acp.settings.scope-open")
					.on_click(msg(KEY, Action::Act("update-agent".into())))
					.into(),
			);
		}
		let mut id_col = ui::col().key("id").role("acp.settings.hero-id").child(
			ui::text(title)
				.key("title")
				.role("acp.settings.hero-title")
				.truncate("end"),
		);
		if !meta_parts.is_empty() {
			id_col = id_col.child(
				ui::text(meta_parts.join(" · "))
					.key("meta")
					.role("acp.settings.hero-meta")
					.truncate("end"),
			);
		}
		let mut top = ui::row()
			.key("top")
			.role("acp.settings.hero-top")
			.child(id_col);
		if !acts.is_empty() {
			top = top.child(
				ui::row()
					.key("acts")
					.role("acp.settings.hero-acts")
					.children(acts),
			);
		}
		let mut card = ui::col()
			.key("hero-card")
			.prop("slot", "section:hero")
			.role("acp.settings.hero")
			.child(top);
		if let Some(quota) = &snap.quota {
			let now = Timestamp::now();
			let meters: Vec<Node<Msg>> = quota
				.pools
				.iter()
				.flat_map(|p| p.meters.iter())
				.filter_map(|meter| {
					let used = used_fraction(meter)?;
					let name = meter
						.window
						.as_deref()
						.map(window_label)
						.or_else(|| meter.label.clone())
						.or_else(|| meter.id.clone())
						.unwrap_or_default();
					let left = ((1.0 - used) * 100.0).clamp(0.0, 100.0).floor();
					let (tone, meter_tone) =
						if meter.status == Some(LimitStatus::Rejected) || used >= 1.0 {
							("bad", "error")
						} else if meter.status == Some(LimitStatus::Warning) || used >= 0.8 {
							("warn", "warning")
						} else {
							("ok", "accent")
						};
					let mut row = ui::row()
						.key(format!("m-{name}"))
						.role("acp.settings.meter-row")
						.align("center")
						.child(
							ui::text(name)
								.key("name")
								.role("acp.settings.meter-name")
								.truncate("end"),
						)
						.child(
							ui::meter()
								.key("bar")
								.style("bar")
								.size("sm")
								.tone(meter_tone)
								.value(used.clamp(0.0, 1.0)),
						)
						.child(
							ui::text(tr!("overlays_usage.left", percent = left as u64))
								.key("pct")
								.role("acp.settings.meter-pct")
								.tone(surface_tone(tone)),
						);
					if let Some((short, _)) = meter.resets_at.and_then(|at| reset(at, now)) {
						row = row.child(
							ui::text(tr!("overlays_usage.resets", time = short))
								.key("reset")
								.role("acp.settings.meter-reset"),
						);
					}
					Some(row.into())
				})
				.take(4)
				.collect();
			if !meters.is_empty() {
				card = card.child(
					ui::col()
						.key("meters")
						.role("acp.settings.hero-meters")
						.children(meters),
				);
			}
		}
		card.into()
	}

	/// Three agent-tailored clickable summary tiles (`slot: "section:summary"`).
	pub(super) fn summary_tiles(&self) -> Node<Msg> {
		let tiles = self.tiles();
		let cards: Vec<Node<Msg>> = tiles
			.into_iter()
			.enumerate()
			.map(|(idx, tile)| {
				let mut node = ui::col()
					.key(format!("tile-{idx}"))
					.role("acp.settings.tile")
					.on_click(msg(KEY, Action::Act(format!("page:{}", tile.page))))
					.child(
						ui::row()
							.key("head")
							.role("acp.settings.tile-head")
							.child(ui::text(tile.label).key("lbl").truncate("end"))
							.child(ui::icon("chev-r").key("chev")),
					)
					.child(
						ui::text(tile.value)
							.key("val")
							.role("acp.settings.tile-value")
							.truncate("end"),
					);
				let mut note = ui::text(tile.note)
					.key("note")
					.role("acp.settings.tile-note")
					.truncate("end");
				if let Some(tone) = tile.tone {
					note = note.tone(surface_tone(tone));
				}
				node = node.child(note);
				node.into()
			})
			.collect();
		ui::row()
			.key("summary-tiles")
			.prop("slot", "section:summary")
			.role("acp.settings.tiles")
			.children(cards)
			.into()
	}

	fn mcp_tile(&self) -> Tile {
		let (on, total) = self.mcp_count();
		let value = if total == 0 {
			tr!("settings.tile_none").into_owned()
		} else {
			tr!("settings.tile_mcp_count", on = on, total = total)
		};
		let docs = self.instructions_present();
		let note = if docs.is_empty() {
			tr!("settings.tile_manage").into_owned()
		} else {
			docs.join(" · ")
		};
		Tile { page: "mcp", label: tr!("settings.page_mcp").into_owned(), value, note, tone: None }
	}

	fn tiles(&self) -> Vec<Tile> {
		let words = self.words();
		match self.id.as_str() {
			"agy" => {
				let perm = self
					.effective("toolPermission")
					.and_then(Value::as_str)
					.unwrap_or("request-review");
				let sandbox = self
					.effective("enableTerminalSandbox")
					.and_then(Value::as_bool)
					.unwrap_or(false);
				let (note, tone) = if perm == "proceed-in-sandbox" && !sandbox {
					(tr!("settings.agy_sandbox_needed").into_owned(), Some("warn"))
				} else if sandbox {
					(tr!("settings.tile_sandbox_on").into_owned(), Some("ok"))
				} else {
					(tr!("settings.tile_sandbox_off").into_owned(), None)
				};
				let deny = count_list(self.effective("permissions.deny"));
				let ask = count_list(self.effective("permissions.ask"));
				let allow = count_list(self.effective("permissions.allow"));
				let perm_key = match perm {
					"proceed-in-sandbox" => "sandbox_proceed",
					"request-review" => "request_review",
					"always-proceed" => "always_proceed",
					other => other,
				};
				vec![
					Tile {
						page: "permissions",
						label: words.name("page", "permissions"),
						value: words.name("v", perm_key),
						note,
						tone,
					},
					Tile {
						page:  "permissions",
						label: tr!("settings.tile_rules").into_owned(),
						value: tr!("settings.tile_rules_order").into_owned(),
						note:  format!("{deny} deny · {ask} ask · {allow} allow"),
						tone:  None,
					},
					self.mcp_tile(),
				]
			},
			"codex" => {
				let sandbox = self
					.effective("sandbox_mode")
					.and_then(Value::as_str)
					.unwrap_or("workspace-write");
				let reviewer = self
					.effective("approvals_reviewer")
					.and_then(Value::as_str)
					.unwrap_or("user");
				let policy = self
					.effective("approval_policy")
					.and_then(Value::as_str)
					.unwrap_or("on-request");
				let value = if policy == "never" && sandbox == "danger-full-access" {
					words.name("v", "full_access")
				} else if sandbox == "read-only" {
					words.name("v", "look_only")
				} else if reviewer == "auto_review" {
					words.name("v", "approve_for_me")
				} else {
					words.name("v", "ask_approval")
				};
				let docs = self.instructions_present();
				let doc_note = if docs.is_empty() {
					tr!("settings.tile_no_instructions").into_owned()
				} else {
					docs.join(" · ")
				};
				vec![
					Tile {
						page: "permissions",
						label: words.name("page", "permissions"),
						value,
						note: format!("{policy} · {sandbox}"),
						tone: (policy == "never").then_some("warn"),
					},
					Tile {
						page:  "personal",
						label: words.name("page", "personal"),
						value: if self.effective("features.memories").and_then(Value::as_bool)
							== Some(true)
						{
							tr!("settings.tile_memory_on").into_owned()
						} else {
							tr!("settings.tile_memory_off").into_owned()
						},
						note:  doc_note,
						tone:  None,
					},
					self.mcp_tile(),
				]
			},
			"claude" => {
				let mode = self
					.effective("permissions.defaultMode")
					.and_then(Value::as_str)
					.unwrap_or("default");
				let mode_key = match mode {
					"acceptEdits" => "accept_edits",
					"bypassPermissions" => "bypass",
					"default" => "manual",
					other => other,
				};
				let deny = count_list(self.effective("permissions.deny"));
				let ask = count_list(self.effective("permissions.ask"));
				let allow = count_list(self.effective("permissions.allow"));
				let docs = self.instructions_present();
				vec![
					Tile {
						page:  "permissions",
						label: words.name("page", "permissions"),
						value: words.name("v", mode_key),
						note:  format!("{deny} deny · {ask} ask · {allow} allow"),
						tone:  (mode == "bypassPermissions").then_some("warn"),
					},
					Tile {
						page:  "context",
						label: words.name("page", "context"),
						value: if self.effective("autoMemoryEnabled").and_then(Value::as_bool)
							== Some(false)
						{
							tr!("settings.tile_memory_off").into_owned()
						} else {
							tr!("settings.tile_memory_on").into_owned()
						},
						note:  if docs.is_empty() {
							tr!("settings.tile_no_instructions").into_owned()
						} else {
							docs.join(" · ")
						},
						tone:  None,
					},
					self.mcp_tile(),
				]
			},
			"opencode" => {
				let providers = self
					.effective("providers")
					.and_then(Value::as_object)
					.map_or(0, serde_json::Map::len);
				let rules = count_list(self.effective("permissions"));
				vec![
					Tile {
						page:  "models",
						label: words.name("page", "models"),
						value: if providers == 0 {
							tr!("settings.tile_default").into_owned()
						} else {
							tr!("settings.tile_count", count = providers)
						},
						note:  words.name("page", "roles"),
						tone:  None,
					},
					Tile {
						page:  "permissions",
						label: words.name("page", "permissions"),
						value: tr!("settings.tile_last_wins").into_owned(),
						note:  tr!("settings.entries", count = rules),
						tone:  None,
					},
					self.mcp_tile(),
				]
			},
			"copilot" => {
				let tier = self
					.effective("autoTier")
					.and_then(Value::as_str)
					.unwrap_or("default");
				let sandbox = self
					.effective("sandbox.enabled")
					.and_then(Value::as_bool)
					.unwrap_or(false);
				vec![
					Tile {
						page:  "model",
						label: words.name("page", "model"),
						value: if tier == "default" {
							tr!("settings.tile_default").into_owned()
						} else {
							words.name("v", tier)
						},
						note:  words.name("sec", "plan"),
						tone:  None,
					},
					Tile {
						page:  "sandbox",
						label: words.name("page", "sandbox"),
						value: if sandbox {
							tr!("settings.tile_sandbox_on").into_owned()
						} else {
							tr!("settings.tile_sandbox_off").into_owned()
						},
						note:  words.name("sec", "files"),
						tone:  sandbox.then_some("ok"),
					},
					self.mcp_tile(),
				]
			},
			"vibe" => {
				let policy = self
					.effective("default_approval_policy")
					.and_then(Value::as_str)
					.unwrap_or("accept-edits");
				let policy_key = match policy {
					"ask" => "policy_ask",
					"accept-edits" => "policy_edits",
					"smart-approve" => "policy_smart",
					"auto-approve" => "policy_auto",
					other => other,
				};
				let tool_count = self
					.effective("tools")
					.and_then(Value::as_object)
					.map_or(0, serde_json::Map::len);
				vec![
					Tile {
						page:  "permissions",
						label: words.name("page", "permissions"),
						value: words.name("v", policy_key),
						note:  tr!("settings.tile_manage").into_owned(),
						tone:  (policy == "auto-approve").then_some("warn"),
					},
					Tile {
						page:  "tools",
						label: words.name("page", "tools"),
						value: if tool_count == 0 {
							tr!("settings.tile_default").into_owned()
						} else {
							tr!("settings.tile_count", count = tool_count)
						},
						note:  tr!("settings.tile_manage").into_owned(),
						tone:  None,
					},
					self.mcp_tile(),
				]
			},
			"pi" => {
				let thinking = self
					.effective("defaultThinkingLevel")
					.and_then(Value::as_str)
					.unwrap_or("medium");
				let steer = self
					.effective("steeringMode")
					.and_then(Value::as_str)
					.unwrap_or("one-at-a-time");
				let pkgs = count_list(self.effective("packages"));
				vec![
					Tile {
						page:  "model",
						label: words.name("page", "model"),
						value: words.name("v", thinking),
						note:  words.name("sec", "thinking"),
						tone:  None,
					},
					Tile {
						page:  "workflow",
						label: words.name("page", "workflow"),
						value: words.name("v", steer.replace('-', "_").as_str()),
						note:  words.name("k", "steering"),
						tone:  None,
					},
					Tile {
						page:  "packages",
						label: words.name("page", "packages"),
						value: tr!("settings.entries", count = pkgs),
						note:  tr!("settings.tile_manage").into_owned(),
						tone:  None,
					},
				]
			},
			_ => vec![self.mcp_tile()],
		}
	}
}
