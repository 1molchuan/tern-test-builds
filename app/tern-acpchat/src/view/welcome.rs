//! The chat's opening card (`omp.welcome`): the agent's logo, name and
//! version, and a tip.

use stencil_acp::catalog::AgentIcon;
use tern_sdk::ui::{self, Node, Span};

use super::Context;
use crate::msg::Msg;

/// The agent's logo as SVG bytes: the named Tern icon, else the
/// registry's cached file. Upload it as an `image/svg+xml` blob and pass the
/// id as `Context::logo`.
pub fn logo_svg(icon: &AgentIcon) -> Option<Vec<u8>> {
	match icon {
		AgentIcon::Named(name) => tern_icons::Icon::ALL
			.iter()
			.find(|i| i.name() == *name)
			.map(|i| i.source().as_bytes().to_vec()),
		AgentIcon::Svg(path) => std::fs::read(path).ok(),
		AgentIcon::None => None,
	}
}

/// The tips every chat has, then those of one agent's own.
const TIPS: [&str; 9] = [
	"welcome.tip",
	"welcome.tip_shell",
	"welcome.tip_shell_private",
	"welcome.tip_files",
	"welcome.tip_changed",
	"welcome.tip_paste",
	"welcome.tip_annotate",
	"welcome.tip_follow_up",
	"welcome.tip_history",
];

/// Tip number `turn` for agent `id`: its own come up as often as they are
/// many, among the shared ones.
pub fn tip(id: &str, turn: u64) -> String {
	let own: &[&str] = match id {
		"claude" => &["welcome.tip_claude_plan", "welcome.tip_claude_rewind"],
		"codex" => &["welcome.tip_codex_review"],
		"copilot" => &["welcome.tip_copilot_model"],
		"agy" => &["welcome.tip_agy_agents"],
		"vibe" => &["welcome.tip_vibe_mode"],
		"opencode" => &["welcome.tip_opencode_model"],
		_ => &[],
	};
	let count = (TIPS.len() + own.len()) as u64;
	let at = usize::try_from(turn % count).unwrap_or_default();
	let key = own.get(at).copied().unwrap_or_else(|| TIPS[at - own.len()]);
	stencil_i18n::tr!(key).into_owned()
}

/// The welcome card, keyed `key`.
pub fn node(key: &str, cx: &Context<'_>) -> Node<Msg> {
	let mut mark = ui::col().key("mark").role("omp.welcome.mark").child(
		ui::text(Span::new(cx.name).style("strong"))
			.key("wordmark")
			.role("omp.welcome.wordmark")
			.wrap("none"),
	);
	if !cx.version.is_empty() {
		mark = mark.child(
			ui::text(Span::new(cx.version).style("dim"))
				.key("version")
				.role("omp.welcome.version")
				.wrap("none"),
		);
	}
	let mut lockup = ui::row()
		.key("lockup")
		.role("omp.welcome.lockup")
		.align("center")
		.gap("md");
	if let Some(logo) = cx.logo {
		lockup = lockup.child(
			ui::image()
				.key("logo")
				.role("omp.welcome.logo")
				.blob(logo)
				.alt(cx.name)
				.w(52.0)
				.h(52.0),
		);
	}
	ui::card()
		.key(key)
		.role("omp.welcome")
		.child(lockup.child(mark))
		.child(
			ui::row()
				.key("tip")
				.role("omp.welcome.tip")
				.align("start")
				.gap("sm")
				.child(
					ui::icon("lightbulb")
						.key("icon")
						.role("omp.welcome.tip-icon"),
				)
				.child(
					ui::text(cx.tip)
						.key("text")
						.role("omp.welcome.tip-text")
						.wrap("word"),
				),
		)
		.into()
}
