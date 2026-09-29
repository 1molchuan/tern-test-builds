//! The program palette (spec §10) as CSS custom properties.
//!
//! With "Use program colors" on (the default), the program's resolved theme
//! (the `t` message, one variant per appearance) colours its surface. The
//! view sets the properties [`resolve`] returns on its region roots, so a
//! palette, variant or on/off change is a variable swap: nothing re-renders.
//!
//! - `--sf-p-<token>`: every text token (`ThemeColor`: `toolTitle`,
//!   `statusLineModel`, `syntax*`, `md*`, …) as a hex colour. Spans with an omp
//!   token read it with the Tern mapping as fallback ([`crate::text`]);
//!   `.sf-pal` rules colour code highlighting and markdown from the `syntax*`
//!   and `md*` ones.
//! - `--sf-c-<semantic>` and the tone triples (`--sf-ok-rgb`, …): the semantic
//!   span tokens and card tones resolved through the palette ([`SEMANTIC`],
//!   [`TONES`]).
//! - `--sf-tint-<tone>`, `--sf-sel`, `--sf-mark-bg`, `--sf-status-bg`: the
//!   `ThemeBg` fills as translucent tints blended over Tern's surface, so glass
//!   and hairlines survive.
//!
//! Every text colour is contrast-corrected
//! ([`stencil_termview::contrast::correct`]) against each background it can
//! land on: the surface itself and the surface under each tint.

use std::collections::BTreeMap;

use stencil_termview::contrast;
use stencil_ui::color::{Rgb8, Rgba8};

/// WCAG contrast body text keeps.
const MIN_TEXT: f64 = 4.5;
/// Contrast quiet tokens (muted, dim, borders, separators, comments) keep.
const MIN_QUIET: f64 = 3.0;
/// Opacity of `ThemeBg` tints over the surface.
const TINT_ALPHA: f32 = 0.6;

/// Semantic span tokens and the palette tokens they resolve through, first
/// present wins.
pub const SEMANTIC: &[(&str, &[&str])] = &[
	("accent", &["accent"]),
	("success", &["success"]),
	("warning", &["warning"]),
	("error", &["error"]),
	("muted", &["muted"]),
	("dim", &["dim"]),
	("ins", &["toolDiffAdded", "success"]),
	("del", &["toolDiffRemoved", "error"]),
	("link", &["mdLink", "accent"]),
	("path", &["statusLinePath", "mdLinkUrl"]),
	("code", &["mdCode"]),
	("num", &["syntaxNumber"]),
	("info", &["syntaxType"]),
];

/// Tone triples (`r,g,b` properties of `surface.css`) and their tokens.
pub const TONES: &[(&str, &str)] = &[
	("--sf-accent-rgb", "accent"),
	("--sf-ok-rgb", "success"),
	("--sf-warn-rgb", "warning"),
	("--sf-bad-rgb", "error"),
	("--sf-muted-rgb", "muted"),
];

/// `ThemeBg` fills and the tint properties they become.
pub const TINTS: &[(&str, &str)] = &[
	("--sf-tint-success", "toolSuccessBg"),
	("--sf-tint-error", "toolErrorBg"),
	("--sf-tint-pending", "toolPendingBg"),
	("--sf-tint-user", "userMessageBg"),
	("--sf-tint-custom", "customMessageBg"),
	("--sf-tint-neutral", "cardBg"),
	("--sf-tint-info", "infoBg"),
	("--sf-sel", "selectedBg"),
	("--sf-mark-bg", "selectedBg"),
	("--sf-status-bg", "statusLineBg"),
];

/// Whether palette token `token` is a fill (`ThemeBg` and the export
/// backgrounds): never a text colour.
pub fn is_fill(token: &str) -> bool {
	token.ends_with("Bg")
}

/// Whether text token `token` is meant to read quietly.
fn quiet(token: &str) -> bool {
	matches!(token, "muted" | "dim" | "thinkingOff" | "syntaxComment" | "mdHr")
		|| token.starts_with("border")
		|| token.ends_with("Border")
		|| token.ends_with("Sep")
}

/// The palette variant for a `dark` appearance: the matching one, else the
/// only one there is.
pub fn variant<'a>(
	dark: &'a BTreeMap<String, String>,
	light: &'a BTreeMap<String, String>,
	want_dark: bool,
) -> &'a BTreeMap<String, String> {
	match (want_dark, dark.is_empty(), light.is_empty()) {
		(true, false, _) | (false, false, true) => dark,
		_ => light,
	}
}

/// The custom properties for palette `map` over surface background `bg`,
/// correcting text towards the theme's ANSI `anchors` (see the module docs).
pub fn resolve(
	map: &BTreeMap<String, String>,
	bg: Rgb8,
	anchors: &[Rgb8],
) -> Vec<(String, String)> {
	let colors: BTreeMap<&str, Rgb8> = map
		.iter()
		.filter_map(|(k, v)| Some((k.as_str(), Rgba8::parse_hex(v.trim())?.rgb())))
		.collect();
	let mut out = Vec::new();
	// Tints and the backgrounds text can land on.
	let mut grounds = vec![bg];
	for (prop, token) in TINTS {
		if let Some(&fill) = colors.get(token) {
			let [r, g, b] = fill.0;
			out.push(((*prop).to_owned(), format!("rgba({r},{g},{b},{TINT_ALPHA})")));
			let ground = blend(fill, bg, TINT_ALPHA);
			if !grounds.contains(&ground) {
				grounds.push(ground);
			}
		}
	}
	let fit = |token: &str, color: Rgb8| {
		let min = if quiet(token) { MIN_QUIET } else { MIN_TEXT };
		grounds
			.iter()
			.fold(color, |c, &ground| contrast::correct(c, ground, anchors, min))
	};
	let text: BTreeMap<&str, Rgb8> = colors
		.iter()
		.filter(|(k, _)| !is_fill(k))
		.map(|(&k, &c)| (k, fit(k, c)))
		.collect();
	for (token, color) in &text {
		out.push((format!("--sf-p-{token}"), hex(*color)));
	}
	for (semantic, tokens) in SEMANTIC {
		if let Some(color) = tokens.iter().find_map(|t| text.get(t)) {
			out.push((format!("--sf-c-{semantic}"), hex(*color)));
		}
	}
	for (prop, token) in TONES {
		if let Some(Rgb8([r, g, b])) = text.get(token) {
			out.push(((*prop).to_owned(), format!("{r},{g},{b}")));
		}
	}
	out
}

/// `fill` at `alpha` over `bg`.
fn blend(fill: Rgb8, bg: Rgb8, alpha: f32) -> Rgb8 {
	let mix = |f: u8, b: u8| {
		let v = f32::from(f)
			.mul_add(alpha, f32::from(b) * (1.0 - alpha))
			.round()
			.clamp(0.0, 255.0);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "clamped to 0..=255"
		)]
		let v = v as u8;
		v
	};
	Rgb8([mix(fill.0[0], bg.0[0]), mix(fill.0[1], bg.0[1]), mix(fill.0[2], bg.0[2])])
}

/// `#rrggbb`.
fn hex(Rgb8([r, g, b]): Rgb8) -> String {
	format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
	use super::*;

	fn palette(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
		pairs
			.iter()
			.map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
			.collect()
	}

	fn get<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
		vars
			.iter()
			.find(|(k, _)| k == name)
			.map(|(_, v)| v.as_str())
	}

	const DARK_BG: Rgb8 = Rgb8([11, 11, 12]);

	#[test]
	fn readable_colours_pass_through_and_map_to_semantic_tokens_and_tones() {
		let vars = resolve(
			&palette(&[("accent", "#7aa2f7"), ("toolDiffAdded", "#9ece6a"), ("success", "#73daca")]),
			DARK_BG,
			&[],
		);
		assert_eq!(get(&vars, "--sf-p-accent"), Some("#7aa2f7"));
		assert_eq!(get(&vars, "--sf-c-accent"), Some("#7aa2f7"));
		assert_eq!(
			get(&vars, "--sf-c-ins"),
			Some("#9ece6a"),
			"ins resolves through toolDiffAdded before success"
		);
		assert_eq!(get(&vars, "--sf-c-success"), Some("#73daca"));
		assert_eq!(get(&vars, "--sf-accent-rgb"), Some("122,162,247"));
	}

	#[test]
	fn fills_become_tints_never_text_and_text_stays_readable_on_them() {
		// A dim text over a user-message fill: it must read on the tinted
		// card as well as on the bare surface.
		let vars =
			resolve(&palette(&[("userMessageBg", "#343541"), ("text", "#6a6a74")]), DARK_BG, &[]);
		assert_eq!(get(&vars, "--sf-tint-user"), Some("rgba(52,53,65,0.6)"));
		assert_eq!(get(&vars, "--sf-p-userMessageBg"), None);
		let text = Rgba8::parse_hex(get(&vars, "--sf-p-text").expect("text"))
			.expect("hex")
			.rgb();
		let tinted = blend(Rgb8([52, 53, 65]), DARK_BG, TINT_ALPHA);
		assert!(text.contrast(tinted) >= MIN_TEXT && text.contrast(DARK_BG) >= MIN_TEXT);
	}

	#[test]
	fn faint_colours_are_corrected_quiet_ones_to_a_lower_bar() {
		// Dark-theme greys on a light surface.
		let light = Rgb8([252, 252, 251]);
		let vars = resolve(
			&palette(&[("toolTitle", "#e8e8e8"), ("muted", "#e8e8e8"), ("broken", "red;x")]),
			light,
			&[],
		);
		let read = |name| {
			Rgba8::parse_hex(get(&vars, name).expect(name))
				.expect("hex")
				.rgb()
				.contrast(light)
		};
		assert!(read("--sf-p-toolTitle") >= MIN_TEXT);
		let muted = read("--sf-p-muted");
		assert!((MIN_QUIET..MIN_TEXT).contains(&muted), "muted stays quiet: {muted}");
		assert_eq!(get(&vars, "--sf-p-broken"), None, "only colour literals pass");
	}

	#[test]
	fn the_variant_follows_the_appearance_and_falls_back_to_the_only_one() {
		let (dark, light, none) =
			(palette(&[("a", "#000")]), palette(&[("a", "#fff")]), BTreeMap::new());
		assert_eq!(variant(&dark, &light, true), &dark);
		assert_eq!(variant(&dark, &light, false), &light);
		assert_eq!(variant(&dark, &none, false), &dark);
		assert_eq!(variant(&none, &light, true), &light);
	}
}
