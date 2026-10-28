//! Tones, span tokens and omp theme tokens (`docs/src/elements/text.md`)
//! resolved to the surface's CSS classes.
//!
//! Semantic tokens (`muted`, `path`, `ins`, …) become `sf-t-<token>`
//! classes. omp theme tokens (`toolTitle`, `statusLineModel`, …) map to the
//! nearest semantic token, so Tern's theme colors them.

/// The tones a node's chrome can take (the common `tone` prop).
pub const TONES: &[&str] =
	&["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"];

/// Semantic span tokens, each styled by `.sf-t-<token>`.
pub const TOKENS: &[&str] = &[
	"muted", "dim", "strong", "em", "accent", "success", "warning", "error", "info", "code", "mono",
	"path", "key", "link", "num", "ins", "del", "mark", "typo", "icon", "hide",
];

/// The semantic tokens that name a color (`--sf-c-<token>` in
/// `surface.css`); the rest of [`TOKENS`] only set weight, face or visibility.
const COLORED: &[&str] = &[
	"muted", "dim", "accent", "success", "warning", "error", "info", "code", "path", "key", "link",
	"num", "ins", "del",
];

/// omp theme tokens (`ThemeColor`/`ThemeBg`,
/// `packages/tui/src/theme/schema.ts`) and the semantic token each maps to by
/// default.
const OMP_TOKENS: &[(&str, &str)] = &[
	("text", ""),
	("accent", "accent"),
	("dim", "dim"),
	("muted", "muted"),
	("error", "error"),
	("success", "success"),
	("warning", "warning"),
	("border", "muted"),
	("borderAccent", "accent"),
	("borderMuted", "dim"),
	("bashMode", "warning"),
	("pythonMode", "info"),
	("customMessageLabel", "accent"),
	("customMessageText", ""),
	("customMessageBg", ""),
	("mdCode", "code"),
	("mdCodeBlock", "mono"),
	("mdCodeBlockBorder", "muted"),
	("mdHeading", "strong"),
	("mdHr", "muted"),
	("mdLink", "link"),
	("mdLinkUrl", "muted"),
	("mdListBullet", "accent"),
	("mdQuote", "muted"),
	("mdQuoteBorder", "muted"),
	("selectedBg", ""),
	("statusLineBg", ""),
	("statusLineContext", "info"),
	("statusLineCost", "success"),
	("statusLineDirty", "warning"),
	("statusLineGitClean", "success"),
	("statusLineGitDirty", "warning"),
	("statusLineModel", "accent"),
	("statusLineOutput", "muted"),
	("statusLinePath", "path"),
	("statusLineSep", "dim"),
	("statusLineSpend", "muted"),
	("statusLineStaged", "success"),
	("statusLineSubagents", "info"),
	("statusLineUntracked", "muted"),
	("syntaxComment", "muted"),
	("syntaxFunction", "accent"),
	("syntaxKeyword", "info"),
	("syntaxNumber", "num"),
	("syntaxOperator", "muted"),
	("syntaxPunctuation", "muted"),
	("syntaxString", "success"),
	("syntaxType", "info"),
	("syntaxVariable", ""),
	("thinkingText", "muted"),
	("thinkingOff", "dim"),
	("thinkingMinimal", "muted"),
	("thinkingLow", "info"),
	("thinkingMedium", "accent"),
	("thinkingHigh", "warning"),
	("thinkingXhigh", "error"),
	("thinkingMax", "error"),
	("toolDiffAdded", "ins"),
	("toolDiffRemoved", "error"),
	("toolDiffContext", "muted"),
	("toolOutput", ""),
	("toolTitle", "strong"),
	("toolErrorBg", ""),
	("toolPendingBg", ""),
	("toolSuccessBg", ""),
	("userMessageBg", ""),
	("userMessageText", ""),
];

/// The classes for span style `s` (space-separated tokens): semantic tokens
/// as `sf-t-<token>`, omp theme tokens mapped to theirs. Unknown tokens are
/// dropped.
pub fn span_classes(style: &str) -> Vec<&'static str> {
	let mut out = Vec::new();
	for token in style.split_ascii_whitespace() {
		let semantic = TOKENS.iter().find(|t| **t == token).copied().or_else(|| {
			OMP_TOKENS
				.iter()
				.find(|(omp, _)| *omp == token)
				.map(|(_, s)| *s)
		});
		if let Some(s) = semantic.filter(|s| !s.is_empty())
			&& !out.contains(&s)
		{
			out.push(s);
		}
	}
	out
}

/// The color a span styled `style` draws its text in, as a fill value.
///
/// For `background-color`, `stroke`, a chart's `--chart-c`: a meter part or a
/// chart then reads as the legend swatch that names it. The first token
/// that is or maps to a semantic color token ([`span_classes`]) gives its
/// `--sf-c-<token>`; `None` when `style` names no color.
pub fn fill_color(style: &str) -> Option<String> {
	let token = span_classes(style)
		.into_iter()
		.find(|t| COLORED.contains(t))?;
	Some(format!("var(--sf-c-{token})"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn omp_tokens_map_to_semantic_classes_and_unknown_tokens_drop() {
		assert_eq!(span_classes("toolDiffAdded strong bogus"), ["ins", "strong"]);
		assert_eq!(span_classes("statusLineModel accent"), ["accent"]);
		assert!(span_classes("userMessageBg text").is_empty());
	}

	#[test]
	fn fills_take_the_color_the_same_span_would() {
		assert_eq!(fill_color("warning").as_deref(), Some("var(--sf-c-warning)"));
		assert_eq!(fill_color("customMessageLabel").as_deref(), Some("var(--sf-c-accent)"));
		assert_eq!(fill_color("strong toolDiffAdded muted").as_deref(), Some("var(--sf-c-ins)"));
		assert_eq!(fill_color("strong"), None);
		assert_eq!(fill_color("userMessageText"), None);
	}
}
