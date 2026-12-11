//! Tones, span tokens and omp theme tokens (`docs/src/elements/text.md`)
//! resolved to the surface's CSS classes.
//!
//! Semantic tokens (`muted`, `path`, `ins`, …) become `sf-t-<token>`
//! classes. omp theme tokens (`toolTitle`, `statusLineModel`, …) map to the
//! nearest semantic token, and draw in the host theme's own color for the
//! token when it sets one ([`omp_var`]): Tern's themes are omp themes, so
//! a heading reads in its theme's `mdHeading`.

/// The tones a node's chrome can take (the common `tone` prop).
pub const TONES: &[&str] =
	&["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"];

/// Semantic span tokens, each styled by `.sf-t-<token>`.
pub const TOKENS: &[&str] = &[
	"muted", "dim", "strong", "em", "accent", "success", "warning", "error", "info", "pending",
	"code", "mono", "path", "key", "link", "num", "ins", "del", "mark", "typo", "icon", "hide",
	"title",
];

/// The semantic tokens that name a color (`--sf-c-<token>` in
/// `surface.css`); the rest of [`TOKENS`] only set weight, face or visibility.
const COLORED: &[&str] = &[
	"muted", "dim", "accent", "success", "warning", "error", "info", "code", "path", "key", "link",
	"num", "ins", "del",
];

/// omp theme tokens and the semantic token each maps to by default.
///
/// The tokens are omp's `ThemeColor` and `ThemeBg`
/// (`packages/tui/src/theme/schema.ts`). A host whose theme is an omp theme
/// gives each text token (not a fill, [`is_fill`]) its color through
/// [`omp_var`].
pub const OMP_TOKENS: &[(&str, &str)] = &[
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
	("btwMode", "accent"),
	("customMessageLabel", "accent"),
	("customMessageText", ""),
	("customMessageBg", ""),
	("mdCode", "code"),
	("mdCodeBlock", "code"),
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
	("thinkingPersistent", "accent"),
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

/// Whether omp token `token` is a fill (`ThemeBg`: `userMessageBg`,
/// `toolErrorBg`, …): a background, never a text color.
pub fn is_fill(token: &str) -> bool {
	token.ends_with("Bg")
}

/// The custom property a host sets on the root to give omp text token
/// `token` its theme's color: `--omp-<token>`. Unset, everything that reads
/// it falls back to the host's own colors.
pub fn omp_var(token: &str) -> String {
	format!("--omp-{token}")
}

/// The first omp text token of `style` that is not also a semantic token
/// (`accent`, `muted`, … are colored by their classes, whose `--sf-c-*`
/// read the theme's), and the semantic color token it maps to (`None`: it
/// maps to no color).
fn omp_token(style: &str) -> Option<(&'static str, Option<&'static str>)> {
	style.split_ascii_whitespace().find_map(|token| {
		let &(omp, semantic) = OMP_TOKENS.iter().find(|(omp, _)| *omp == token)?;
		(!is_fill(omp) && !TOKENS.contains(&omp))
			.then_some((omp, Some(semantic).filter(|s| COLORED.contains(s))))
	})
}

/// `var(--omp-<token>, <fallback>)` for omp token `token`: the theme's
/// color for it over its semantic token's `--sf-c-<token>`, else `none`.
fn omp_color(token: &str, semantic: Option<&str>, none: &str) -> String {
	let fallback = semantic.map_or_else(|| none.to_owned(), |s| format!("var(--sf-c-{s})"));
	format!("var({}, {fallback})", omp_var(token))
}

/// The inline `color` of a span styled with an omp text token.
///
/// The theme colors that token itself ([`omp_var`]); the semantic class
/// behind it stands for a family (`syntaxKeyword` is `info`), the theme's
/// token for one color. `None` when `style` has no omp text token.
pub fn theme_color(style: &str) -> Option<String> {
	let (token, semantic) = omp_token(style)?;
	Some(omp_color(token, semantic, "inherit"))
}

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
/// chart then reads as the legend swatch that names it. An omp text token
/// wins as it does for text ([`theme_color`], the text color behind it when
/// it maps to no semantic color), then the first semantic color token's
/// `--sf-c-<token>`; `None` when `style` names no color.
pub fn fill_color(style: &str) -> Option<String> {
	if let Some((token, semantic)) = omp_token(style) {
		return Some(omp_color(token, semantic, "currentColor"));
	}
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
	fn omp_tokens_take_the_themes_color_over_their_semantic_one() {
		assert_eq!(
			theme_color("toolDiffAdded").as_deref(),
			Some("var(--omp-toolDiffAdded, var(--sf-c-ins))")
		);
		// `mdHeading` maps to `strong`, which names no color.
		assert_eq!(theme_color("mono mdHeading").as_deref(), Some("var(--omp-mdHeading, inherit)"));
		assert_eq!(
			theme_color("statusLineModel icon").as_deref(),
			Some("var(--omp-statusLineModel, var(--sf-c-accent))")
		);
		assert_eq!(theme_color("muted path"), None, "semantic tokens are colored by their classes");
		assert_eq!(theme_color("userMessageBg"), None, "fills never color text");
		assert_eq!(theme_color("x;color:red"), None);
	}

	#[test]
	fn fills_take_the_color_the_same_span_would() {
		assert_eq!(fill_color("warning").as_deref(), Some("var(--sf-c-warning)"));
		assert_eq!(
			fill_color("customMessageLabel").as_deref(),
			Some("var(--omp-customMessageLabel, var(--sf-c-accent))")
		);
		assert_eq!(
			fill_color("strong toolDiffAdded muted").as_deref(),
			Some("var(--omp-toolDiffAdded, var(--sf-c-ins))"),
			"the omp token wins, as on text"
		);
		assert_eq!(
			fill_color("userMessageText").as_deref(),
			Some("var(--omp-userMessageText, currentColor)"),
			"a token that maps to no color falls back to the text color, never `inherit`"
		);
		assert_eq!(fill_color("strong"), None);
		assert_eq!(fill_color("userMessageBg"), None);
	}
}
