//! The page's mermaid configuration, copied from the web prototype
//! (`research/explorations/agent-canvas/workspace/index.html`, the `Mmd`
//! wrapper at L1205-1294 and the `.mmd svg …` overrides at L549-571).

use std::borrow::Cow;

use serde_json::{Map, Value, json};

use crate::{Theme, measure::LETTER_SPACING_PX};

/// `FONT` (L1210): the mermaid `fontFamily` and `themeVariables.fontFamily`.
pub const FONT: &str = r#""Ioskeley Mono Term", ui-monospace, Menlo, monospace"#;

/// `--mono` (L26): the family stack the page's `.mmd svg` overrides force on
/// every label.
const MONO: &str = r#""Ioskeley Mono Term",ui-monospace,"SF Mono",SFMono-Regular,Menlo,monospace"#;

/// `themeVariables.fontSize` (L1213, L1227): the diagram font size.
pub const FONT_SIZE: &str = "12.5px";

/// Font size in px the page's CSS gives edge and cluster labels (L559, L562).
pub const SMALL_LABEL_PX: f64 = 11.0;

/// `flowchart.nodeSpacing` (L1248).
const NODE_SPACING: u32 = 34;

/// `flowchart.rankSpacing` (L1248).
const RANK_SPACING: u32 = 46;

/// Link stroke the page's CSS special-cases (L555, L557).
pub const ACCENT_LINK: &str = "3b6cff";

/// Dark-mode stroke for accent links (L557).
pub const DARK_ACCENT_LINK: &str = "#4f9bff";

/// `THEMES.light` (L1212-1224), minus `fontFamily`/`darkMode` which
/// [`theme_variables`] adds.
const LIGHT: &[(&str, &str)] = &[
	("fontSize", FONT_SIZE),
	("background", "#ffffff"),
	("primaryColor", "#ffffff"),
	("primaryTextColor", "#1b1c20"),
	("primaryBorderColor", "#b9bdc8"),
	("secondaryColor", "#f4f6fb"),
	("secondaryBorderColor", "#c9ccd6"),
	("secondaryTextColor", "#1b1c20"),
	("tertiaryColor", "#f7f7f5"),
	("tertiaryBorderColor", "#d6d8de"),
	("tertiaryTextColor", "#1b1c20"),
	("lineColor", "#8b909c"),
	("textColor", "#3a3b42"),
	("mainBkg", "#ffffff"),
	("nodeBorder", "#b9bdc8"),
	("clusterBkg", "#f7f8fa"),
	("clusterBorder", "#d8dbe2"),
	("titleColor", "#55575f"),
	("edgeLabelBackground", "#ffffff"),
	("actorBkg", "#ffffff"),
	("actorBorder", "#b9bdc8"),
	("actorTextColor", "#1b1c20"),
	("actorLineColor", "#d0d3da"),
	("signalColor", "#6d7280"),
	("signalTextColor", "#1b1c20"),
	("labelBoxBkgColor", "#f7f8fa"),
	("labelBoxBorderColor", "#c9ccd6"),
	("labelTextColor", "#3a3b42"),
	("loopTextColor", "#55575f"),
	("noteBkgColor", "#f4f6fb"),
	("noteBorderColor", "#c9ccd6"),
	("noteTextColor", "#3a3b42"),
	("activationBkgColor", "#eef3ff"),
	("activationBorderColor", "#3b6cff"),
	("sequenceNumberColor", "#ffffff"),
	("stateBkg", "#ffffff"),
	("stateBorder", "#b9bdc8"),
	("transitionColor", "#8b909c"),
	("transitionLabelColor", "#55575f"),
	("specialStateColor", "#3a3b42"),
	("compositeBackground", "#f7f8fa"),
	("altBackground", "#f7f8fa"),
];

/// `THEMES.dark` (L1226-1238), minus `fontFamily`/`darkMode`, with the
/// surfaces lifted onto the theme's dark card
/// (`crates/theme-geist/styles/theme.css`): nodes a step above it, clusters a
/// step below.
const DARK: &[(&str, &str)] = &[
	("fontSize", FONT_SIZE),
	("background", "#161619"),
	("primaryColor", "#1b1b1f"),
	("primaryTextColor", "#ededed"),
	("primaryBorderColor", "#3a3b40"),
	("secondaryColor", "#1e1f22"),
	("secondaryBorderColor", "#34353a"),
	("secondaryTextColor", "#ededed"),
	("tertiaryColor", "#18181b"),
	("tertiaryBorderColor", "#2c2d31"),
	("tertiaryTextColor", "#ededed"),
	("lineColor", "#6b6e77"),
	("textColor", "#b8b9bd"),
	("mainBkg", "#1b1b1f"),
	("nodeBorder", "#3a3b40"),
	("clusterBkg", "#121214"),
	("clusterBorder", "#2a2b2f"),
	("titleColor", "#8f9097"),
	("edgeLabelBackground", "#161619"),
	("actorBkg", "#1b1b1f"),
	("actorBorder", "#3a3b40"),
	("actorTextColor", "#ededed"),
	("actorLineColor", "#2e2f33"),
	("signalColor", "#8a8c94"),
	("signalTextColor", "#ededed"),
	("labelBoxBkgColor", "#1e1f22"),
	("labelBoxBorderColor", "#34353a"),
	("labelTextColor", "#b8b9bd"),
	("loopTextColor", "#8f9097"),
	("noteBkgColor", "#1e1f22"),
	("noteBorderColor", "#34353a"),
	("noteTextColor", "#b8b9bd"),
	("activationBkgColor", "#10203f"),
	("activationBorderColor", "#3b6cff"),
	("sequenceNumberColor", "#08080a"),
	("stateBkg", "#1b1b1f"),
	("stateBorder", "#3a3b40"),
	("transitionColor", "#6b6e77"),
	("transitionLabelColor", "#8f9097"),
	("specialStateColor", "#b8b9bd"),
	("compositeBackground", "#121214"),
	("altBackground", "#18181b"),
];

/// Variables mermaid derives from [`LIGHT`] that merman 0.8.0 derives
/// differently from 0.8.0-alpha.6, pinned to alpha.6's values, which the
/// page's mermaid 11.16 rendering matched: state labels (0.8.0 copies
/// `stateBkg`, white on white), the end state's fill, state cluster and edge
/// label boxes, flowchart `.arrowheadPath` and the tooltip border.
const LIGHT_DERIVED: &[(&str, &str)] = &[
	("stateLabelColor", "#333"),
	("innerEndBackground", "hsl(40.5882352941, 60%, 83.3333333333%)"),
	("compositeTitleBackground", "#fff4dd"),
	("labelBackgroundColor", "#fff4dd"),
	("arrowheadColor", "#8b909c"),
	("border2", "#d8dbe2"),
];

/// [`LIGHT_DERIVED`] for [`DARK`].
const DARK_DERIVED: &[(&str, &str)] = &[
	("stateLabelColor", "#eee"),
	("innerEndBackground", "hsl(40.5882352941, 60%, 100%)"),
	("compositeTitleBackground", "#fff4dd"),
	("labelBackgroundColor", "#fff4dd"),
	("arrowheadColor", "#6b6e77"),
	("border2", "#2a2b2f"),
];

/// Page tokens the `.mmd svg` overrides read through `var(...)`.
struct Tokens {
	/// `--t3` (light L18; dark: the kit's): tertiary text.
	t3:   &'static str,
	/// `--card` (light L16; dark: the kit's): the surface diagrams sit on.
	card: &'static str,
}

const fn tokens(theme: Theme) -> Tokens {
	match theme {
		Theme::Light => Tokens { t3: "#8a8c94", card: "#ffffff" },
		Theme::Dark => Tokens { t3: "#8a8a92", card: "#161619" },
	}
}

/// The full `mermaid.initialize` object (L1245-1251) for `theme`, with the
/// page's `.mmd svg` overrides carried as `themeCSS`.
///
/// merman (since 0.8.0) defaults to mermaid 12's appearance (ELK layout,
/// `neo` look, 120px `wrappingWidth` and `minNodeWidth`); `layout`, `look` and
/// the flowchart/state `wrappingWidth`/`minNodeWidth` pin the page's mermaid 11
/// defaults instead.
pub fn site_config(theme: Theme) -> Value {
	json!({
		"startOnLoad": false,
		"theme": "base",
		"layout": "dagre",
		"look": "classic",
		"securityLevel": "strict",
		"fontFamily": FONT,
		"flowchart": {
			"curve": "basis",
			"nodeSpacing": NODE_SPACING,
			"rankSpacing": RANK_SPACING,
			"padding": 10,
			"htmlLabels": true,
			"wrappingWidth": 200,
			"minNodeWidth": 0,
		},
		"sequence": {
			"mirrorActors": false,
			"actorMargin": 56,
			"messageMargin": 30,
			"boxMargin": 8,
			"noteMargin": 10,
		},
		// mermaid 11's dagre wrapper spaces every diagram it lays out with
		// `flowchart.nodeSpacing`/`rankSpacing`; merman reads the state
		// diagram's own keys, so they carry the same values.
		"state": {
			"padding": 8,
			"nodeSpacing": NODE_SPACING,
			"rankSpacing": RANK_SPACING,
			"wrappingWidth": 200,
			"minNodeWidth": 0,
		},
		"themeVariables": theme_variables(theme),
		"themeCSS": theme_css(theme),
	})
}

/// One `THEMES[theme]` entry (L1211-1239), e.g. `variable(theme, "lineColor")`.
pub fn variable(theme: Theme, name: &str) -> &'static str {
	theme_pairs(theme)
		.iter()
		.find(|&&(key, _)| key == name)
		.map(|&(_, value)| value)
		.expect("theme variable is defined in THEMES")
}

const fn theme_pairs(theme: Theme) -> &'static [(&'static str, &'static str)] {
	match theme {
		Theme::Light => LIGHT,
		Theme::Dark => DARK,
	}
}

/// `THEMES[themeName]` (L1211-1239), plus [`LIGHT_DERIVED`]/[`DARK_DERIVED`].
fn theme_variables(theme: Theme) -> Value {
	let pairs = theme_pairs(theme);
	let derived = match theme {
		Theme::Light => LIGHT_DERIVED,
		Theme::Dark => DARK_DERIVED,
	};
	let mut map = Map::with_capacity(pairs.len() + derived.len() + 2);
	map.insert("fontFamily".to_owned(), FONT.into());
	map.insert("darkMode".to_owned(), (theme == Theme::Dark).into());
	for &(key, value) in pairs.iter().chain(derived) {
		map.insert(key.to_owned(), value.into());
	}
	Value::Object(map)
}

/// The `!important` half of the page's "mermaid instrument look" (L549-571)
/// as mermaid `themeCSS`: merman scopes it under the diagram id like mermaid
/// does, so the `.mmd svg` prefix is dropped and `var(--t3)`/`var(--card)`/
/// `var(--mono)` become concrete theme values. merman's foreignObject
/// fallback reads these to style label text and backgrounds.
///
/// The non-important declarations live in [`page_css`]: on the page they
/// lose to every rule mermaid scopes under `#id`, which an id-scoped
/// `themeCSS` copy would not.
///
/// L550 (`.mmd svg{font-family}`) targets the root, which the `fontFamily`
/// config already covers with the same stack. L554-557 (`.flowchart-link`
/// dashes keyed on `[style*=…]` substrings) are resolved per link in
/// `restyle` (`lib.rs`), since usvg has no `*=` operator.
fn theme_css(theme: Theme) -> String {
	let Tokens { t3, card } = tokens(theme);
	let small = SMALL_LABEL_PX;
	format!(
		// L551, L553, L558-562 (important parts), L567-571 (important parts)
		"text,.nodeLabel,.edgeLabel,.label,span,p{{font-family:{MONO}!important}}.node rect,.node \
		 polygon,.node path,.node \
		 circle{{stroke-width:1px!important}}.edgeLabel{{color:{t3}!important}}.edgeLabel \
		 p,.edgeLabel \
		 span{{font-size:{small}px!important;background:{card}!important;color:{t3}!important}}.\
		 edgeLabel rect,.labelBkg{{fill:{card}!important;background:{card}!important;opacity:1!\
		 important}}.cluster rect{{stroke-width:1px!important}}.cluster-label \
		 .nodeLabel,.cluster-label \
		 span{{color:{t3}!important;font-size:{small}px!important}}.messageLine0,.\
		 messageLine1{{stroke-width:1px!important}}.messageLine1{{stroke-dasharray:2 \
		 3!important}}.actor{{stroke-width:1px!important}}.loopLine{{stroke-width:1px!important}}.\
		 transition{{stroke-width:1px!important}}"
	)
}

/// The non-important half of L549-571, injected unscoped into the SVG so it
/// has lower specificity than every `#id`-scoped mermaid rule, exactly as the
/// page's `.mmd svg …` selectors do in the browser (e.g. mermaid's
/// `.edge-pattern-solid{stroke-dasharray:0}` keeps state transitions solid
/// and its `.loopLine{stroke-dasharray:2,2}` wins over L570).
///
/// `rx`/`ry` (L552, L561) and `filter` (L565) are CSS properties usvg ignores
/// in stylesheets; `restyle` mirrors them as attributes.
pub fn page_css() -> String {
	format!(
		// L552, L554, L561, L563, L570, L571; L80: labels inherit the page
		// body's letter spacing.
		".node rect{{rx:3px;ry:3px}}.flowchart-link{{stroke-width:1px}}.cluster \
		 rect{{rx:8px;ry:8px}}marker path{{stroke:none}}.loopLine{{stroke-dasharray:2 \
		 3}}.transition{{stroke-dasharray:2 3}}text{{letter-spacing:{LETTER_SPACING_PX}px}}"
	)
}

/// `themed()` (L1241): agent-written sources declare a light-tinted
/// `classDef accent`; in dark mode the first such declaration is restyled.
pub fn themed_source(source: &str, theme: Theme) -> Cow<'_, str> {
	const LIGHT_ACCENT: &str = "classDef accent fill:#eef3ff,stroke:#3b6cff";
	const LIGHT_ACCENT_COLOR: &str = ",color:#1c3a9e";
	const DARK_ACCENT: &str = "classDef accent fill:#0d1a36,stroke:#44a4ff,color:#cfe3ff";

	if theme == Theme::Light {
		return Cow::Borrowed(source);
	}
	let Some(start) = source.find(LIGHT_ACCENT) else {
		return Cow::Borrowed(source);
	};
	let mut end = start + LIGHT_ACCENT.len();
	if source[end..].starts_with(LIGHT_ACCENT_COLOR) {
		end += LIGHT_ACCENT_COLOR.len();
	}
	let mut out = String::with_capacity(source.len() + DARK_ACCENT.len());
	out.push_str(&source[..start]);
	out.push_str(DARK_ACCENT);
	out.push_str(&source[end..]);
	Cow::Owned(out)
}
