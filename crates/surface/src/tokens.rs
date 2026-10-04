//! Tones, span tokens and omp theme tokens (`docs/sdk/src/elements/text.md`)
//! resolved to the surface's CSS classes.
//!
//! Semantic tokens (`muted`, `path`, `ins`, …) become `sf-t-<token>`
//! classes. omp theme tokens (`toolTitle`, `statusLineModel`, …) map to the
//! nearest semantic token, so Tern's theme colors them; with "Use program
//! colors" on, the program palette's variable for the token wins
//! ([`program_color`], [`crate::palette`]).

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

/// The inline `color` that lets the program palette color a span.
///
/// It names the first program token of `style` (any token that is not a
/// semantic one and not a fill): `var(--sf-p-<token>, <Tern's color for it>)`,
/// so switching program colors on or off swaps variables instead of redrawing
/// ([`crate::palette`]). `None` when the style has no such token.
pub fn program_color(style: &str) -> Option<String> {
	let token = program_token(style)?;
	Some(program_var(token, "inherit"))
}

/// The color a span styled `style` draws its text in, as a fill value.
///
/// For `background-color`, `stroke`, a chart's `--chart-c`: a meter part or a
/// chart then reads as the legend swatch that names it. A program token wins
/// as it does for text ([`program_color`], the text color behind it when
/// Tern maps it to none), then a semantic color token's `--sf-c-<token>`.
/// `None` when `style` names no color.
pub fn fill_color(style: &str) -> Option<String> {
	if let Some(token) = program_token(style) {
		return Some(program_var(token, "currentColor"));
	}
	let token = style
		.split_ascii_whitespace()
		.find(|t| COLORED.contains(t))?;
	Some(format!("var(--sf-c-{token})"))
}

/// The first program token of `style`: not semantic, not a fill, and safe
/// to splice into a custom property name.
fn program_token(style: &str) -> Option<&str> {
	style.split_ascii_whitespace().find(|t| {
		!TOKENS.contains(t)
			&& !crate::palette::is_fill(t)
			&& t
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
	})
}

/// Palette variable of program token `token`, over Tern's color for it or
/// `none` when Tern maps it to no color.
fn program_var(token: &str, none: &str) -> String {
	let fallback = OMP_TOKENS
		.iter()
		.find(|(omp, _)| *omp == token)
		.map(|(_, s)| *s)
		.filter(|s| COLORED.contains(s))
		.map_or_else(|| none.to_owned(), |s| format!("var(--sf-c-{s})"));
	format!("var(--sf-p-{token}, {fallback})")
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
	fn program_tokens_read_the_palette_variable_with_terns_color_behind_it() {
		assert_eq!(
			program_color("toolDiffAdded").as_deref(),
			Some("var(--sf-p-toolDiffAdded, var(--sf-c-ins))")
		);
		assert_eq!(
			program_color("mono toolTitle").as_deref(),
			Some("var(--sf-p-toolTitle, inherit)")
		);
		assert_eq!(program_color("mdCode").as_deref(), Some("var(--sf-p-mdCode, var(--sf-c-code))"));
		assert_eq!(
			program_color("statusLineModel icon").as_deref(),
			Some("var(--sf-p-statusLineModel, var(--sf-c-accent))")
		);
		assert_eq!(program_color("muted path"), None, "semantic tokens are colored by their classes");
		assert_eq!(program_color("userMessageBg"), None, "fills never color text");
		assert_eq!(program_color("x;color:red"), None);
	}

	#[test]
	fn fills_take_the_color_the_same_span_would() {
		assert_eq!(fill_color("warning").as_deref(), Some("var(--sf-c-warning)"));
		assert_eq!(
			fill_color("customMessageLabel").as_deref(),
			Some("var(--sf-p-customMessageLabel, var(--sf-c-accent))")
		);
		assert_eq!(
			fill_color("userMessageText").as_deref(),
			Some("var(--sf-p-userMessageText, currentColor)"),
			"a token Tern maps to no color falls back to the text color, never `inherit`"
		);
		assert_eq!(
			fill_color("muted toolDiffAdded").as_deref(),
			Some("var(--sf-p-toolDiffAdded, var(--sf-c-ins))"),
			"the program token wins, as on text"
		);
		assert_eq!(fill_color("strong"), None);
		assert_eq!(fill_color("userMessageBg"), None);
	}
}
