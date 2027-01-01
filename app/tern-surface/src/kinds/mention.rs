//! The same inline agent mark in an editable draft and a sent message.

use stencil_ui::{Document, NodeId, Tag};
use tern_icons::Icon;

use super::chips;

/// Names available on the grid, including remote agents unknown to the
/// program drawing the composer.
pub struct Targets(pub Vec<String>);

/// A launcher's display name and mark. The command still takes its id.
pub fn agent(id: &str) -> Option<(&'static str, Icon)> {
	Some(match id.to_ascii_lowercase().as_str() {
		"omp" => ("oh-my-pi", Icon::AppOmp),
		"codex" => ("Codex", Icon::AppCodex),
		"claude" => ("Claude Code", Icon::AppClaude),
		"copilot" => ("GitHub Copilot", Icon::ProviderGithubCopilot),
		"agy" => ("Antigravity", Icon::AppAntigravity),
		"vibe" => ("Mistral Vibe", Icon::ProviderMistral),
		"opencode" => ("OpenCode", Icon::ProviderOpencode),
		"pi" => ("Pi", Icon::PiMark),
		_ => return None,
	})
}

/// Replace only the presentation of a resolved launch token. Existing
/// chats have their own title and machine in brackets.
pub(super) fn append(ui: &mut Document, parent: NodeId, token: &str) -> bool {
	let Some(target) = token.strip_prefix(['#', '＃']) else {
		return false;
	};
	if target.is_empty() || target.starts_with('[') || target.contains(char::is_whitespace) {
		return false;
	}
	let (host, id) = target.split_at(target.rfind('/').map_or(0, |i| i + 1));
	let (name, icon) = agent(id).unwrap_or((id, Icon::User));
	let mark = ui.create(Tag::Span);
	ui.add_class(mark, "sf-agent-mention");
	ui.set_attr(mark, "data-mention", token.to_owned());
	chips::append_icon(ui, mark, icon);
	ui.append_text(mark, &format!("{host}{name}"));
	ui.append(parent, mark);
	true
}
