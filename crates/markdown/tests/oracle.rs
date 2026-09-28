//! Differential tests against the prototype's JS renderer (fixtures from
//! `tools/oracle/markdown/gen.ts`).

use std::{fmt::Write as _, fs, path::PathBuf};

use serde_json::Value;
use stencil_markdown::{Options, TokenClass, highlight, parse, to_html};

/// The fixture directory.
fn fixtures() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR"))
		.join("tests")
		.join("fixtures")
}

/// A string field of a fixture object.
fn field<'a>(v: &'a Value, key: &str) -> &'a str {
	v[key]
		.as_str()
		.unwrap_or_else(|| panic!("fixture field {key} is not a string"))
}

/// `to_html(parse(src))` equals the JS `renderMarkdown(src).html` for every
/// fixture, and the mermaid sources and level-2 outline match `mermaid` /
/// `heads`.
#[test]
fn render_matches_js() {
	let mut paths: Vec<PathBuf> = fs::read_dir(fixtures())
		.expect("fixtures dir (run `bun tools/oracle/markdown/gen.ts`)")
		.map(|e| e.expect("dir entry").path())
		.filter(|p| p.extension().is_some_and(|e| e == "json") && !p.ends_with("highlight.json"))
		.collect();
	paths.sort();
	assert!(!paths.is_empty(), "no markdown fixtures");

	let mut failures = String::new();
	for path in &paths {
		let name = path
			.file_stem()
			.and_then(|s| s.to_str())
			.unwrap_or_default();
		let fx: Value = serde_json::from_str(&fs::read_to_string(path).expect("read fixture"))
			.expect("fixture JSON");
		let opts = Options { skip_title: fx["skipTitle"].as_bool().unwrap_or(false) };
		let doc = parse(field(&fx, "src"), &opts);

		let html = to_html(&doc);
		let want = field(&fx, "html");
		if html != want {
			let at = html
				.bytes()
				.zip(want.bytes())
				.take_while(|(a, b)| a == b)
				.count();
			let lo = at.saturating_sub(60);
			let _ = writeln!(
				failures,
				"{name}: html differs at byte {at}\n  rust: {:?}\n  js:   {:?}",
				html.get(lo..(at + 80).min(html.len())).unwrap_or(&html),
				want.get(lo..(at + 80).min(want.len())).unwrap_or(want),
			);
		}

		let mermaid: Vec<&str> = fx["mermaid"]
			.as_array()
			.expect("mermaid array")
			.iter()
			.filter_map(Value::as_str)
			.collect();
		if doc.mermaid != mermaid {
			let _ = writeln!(failures, "{name}: mermaid sources differ");
		}

		let heads: Vec<(&str, &str)> = fx["heads"]
			.as_array()
			.expect("heads array")
			.iter()
			.map(|h| (field(h, "id"), field(h, "text")))
			.collect();
		let ours: Vec<(&str, &str)> = doc
			.headings
			.iter()
			.filter(|(level, ..)| *level == 2)
			.map(|(_, id, text)| (id.as_str(), text.as_str()))
			.collect();
		if ours != heads {
			let _ = writeln!(failures, "{name}: outline differs\n  rust: {ours:?}\n  js:   {heads:?}");
		}
	}
	assert!(failures.is_empty(), "{} fixtures, mismatches:\n{failures}", paths.len());
}

/// Tokens rendered the way the prototype's `hl()` writes them.
fn tokens_html(tokens: &[(TokenClass, String)]) -> String {
	let mut out = String::new();
	for (class, text) in tokens {
		let escaped = text
			.replace('&', "&amp;")
			.replace('<', "&lt;")
			.replace('>', "&gt;")
			.replace('"', "&quot;")
			.replace('\'', "&#39;");
		match class.css_class() {
			Some(cls) => {
				let _ = write!(out, r#"<span class="{cls}">{escaped}</span>"#);
			},
			None => out.push_str(&escaped),
		}
	}
	out
}

/// `highlight` equals the JS `hl(code, lang)` for every fenced block in the
/// fixtures and the direct samples, and its tokens always reassemble the input.
#[test]
fn highlight_matches_js() {
	let raw = fs::read_to_string(fixtures().join("highlight.json")).expect("highlight fixture");
	let samples: Value = serde_json::from_str(&raw).expect("highlight JSON");
	let samples = samples.as_array().expect("highlight array");
	assert!(!samples.is_empty(), "no highlight samples");

	let mut failures = String::new();
	for s in samples {
		let (code, lang) = (field(s, "code"), field(s, "lang"));
		let tokens = highlight(code, lang);
		let joined: String = tokens.iter().map(|(_, t)| t.as_str()).collect();
		if joined != code {
			let _ = writeln!(failures, "[{lang}] {code:?}: tokens do not reassemble the input");
		}
		if tokens
			.iter()
			.any(|(c, t)| *c == TokenClass::Plain && t.is_empty())
		{
			let _ = writeln!(failures, "[{lang}] {code:?}: empty plain token");
		}
		let html = tokens_html(&tokens);
		let want = field(s, "html");
		if html != want {
			let _ = writeln!(failures, "[{lang}] {code:?}\n  rust: {html:?}\n  js:   {want:?}");
		}
	}
	assert!(failures.is_empty(), "highlight mismatches:\n{failures}");
}
