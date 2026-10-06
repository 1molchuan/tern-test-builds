//! Parity with zsh: every fixture under `tests/fixtures/prompt-looks/<style>/`
//! holds a bar's facts, the payload zsh's native prompt sent for them before
//! the presets were drawn in Rust (`bar`) and the input line it printed
//! (`input`). The facts, split into the shell's state and the values Tern
//! computes, must draw the same: styled entries as runs of text and pen,
//! shaped blocks as zsh's segments without their separator glyphs (their
//! background and their text's runs), native segments as data, the prefix
//! as the frame's start zsh's bar carried followed by the runs of zsh's
//! input line.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Value, json};

use super::prompt;
use crate::{
	Screen,
	cell::Color,
	prompt_bar::{
		BarLook, BarState, Block, PromptBar, PromptStyle, ShapedBar, StyledBar, StyledRun,
		StyledText,
		model::{Core, Generic, Layout, PromptConfig, ShellState, Values},
	},
};

/// Every fixture: (style, case, contents).
fn fixtures() -> Vec<(PromptStyle, String, Value)> {
	let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/prompt-looks");
	let mut out = Vec::new();
	for style in PromptStyle::ALL
		.into_iter()
		.filter(|&s| s != PromptStyle::Imported)
	{
		let dir = root.join(style.name());
		let mut cases: Vec<_> = std::fs::read_dir(&dir)
			.unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
			.map(|entry| entry.expect("a fixture").path())
			.collect();
		cases.sort();
		for path in cases {
			let text = std::fs::read_to_string(&path).expect("a readable fixture");
			let case = path
				.file_stem()
				.expect("a name")
				.to_string_lossy()
				.into_owned();
			out.push((style, case, serde_json::from_str(&text).expect("valid JSON")));
		}
	}
	out
}

/// The directory the fixtures' values were computed for.
const CWD: &str = "/fixture";

/// A fixture's facts as the shell's state and the values Tern computes.
fn inputs(facts: &Value) -> (ShellState, Values) {
	let int = |key: &str| {
		facts[key]
			.as_i64()
			.map_or(0, |n| i32::try_from(n).expect("a status"))
	};
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "test seconds")]
	let state = ShellState {
		status: int("status"),
		pipestatus: facts["pipestatus"]
			.as_array()
			.map(|codes| {
				codes
					.iter()
					.filter_map(Value::as_i64)
					.map(|n| n as i32)
					.collect()
			})
			.unwrap_or_default(),
		duration_ms: facts["duration"]
			.as_f64()
			.map(|s| (s * 1000.0).round() as u64),
		jobs: facts["jobs"].as_u64().map_or(0, |n| n as u32),
		vi: facts["vi"].as_str().unwrap_or_default().to_owned(),
		..ShellState::default()
	};
	let core = Core::deserialize(facts).expect("core facts");
	(state, Values { cwd: CWD.to_owned(), core, ..Values::default() })
}

/// The bar Tern draws for a fixture's facts in `style`.
fn drawn(style: PromptStyle, facts: &Value) -> PromptBar {
	let (state, values) = inputs(facts);
	PromptConfig { style, ..PromptConfig::default() }.render(&state, &values, CWD)
}

/// zsh's styled bar as shaped blocks: each segment's background and its
/// text without separator glyphs (U+E0B0–E0B3) or backgrounds.
fn zsh_shaped(bar: &StyledBar) -> ShapedBar {
	let blocks = |entries: &[StyledText]| -> Vec<Block> {
		entries
			.iter()
			.filter_map(|entry| {
				let runs: Vec<StyledRun> = entry
					.0
					.iter()
					.map(|run| StyledRun {
						text: run
							.text
							.chars()
							.filter(|c| !('\u{e0b0}'..='\u{e0b3}').contains(c))
							.collect(),
						..run.clone()
					})
					.filter(|run| !run.text.is_empty())
					.collect();
				let bg = runs.first()?.bg;
				let mut text = StyledText::default();
				prompt::append(
					&mut text,
					StyledText(
						runs
							.into_iter()
							.map(|run| StyledRun { bg: Color::Default, ..run })
							.collect(),
					),
				);
				Some(Block { bg, text, joined: false })
			})
			.collect()
	};
	ShapedBar {
		prefix: bar.prefix.clone(),
		suffix: bar.suffix.clone(),
		gap:    bar.gap.clone(),
		left:   blocks(&bar.left),
		right:  blocks(&bar.right),
		indent: bar.indent,
		end:    bar.end.clone(),
	}
}

/// What zsh's bar must look like in Tern: its own look, or as blocks for a
/// shaped preset.
fn zsh_look(fixture: &Value) -> BarLook {
	let zsh = PromptBar::from_json(&fixture["bar"].to_string()).expect("zsh's bar parses");
	match zsh.look {
		BarLook::Styled(styled) if matches!(fixture["style"].as_str(), Some("shaped")) => {
			BarLook::Shaped(zsh_shaped(&styled))
		},
		look => look,
	}
}

/// The prefix zsh drew: its bar's frame start (`styled.start`, drawn by the
/// terminal over the columns the input line skipped with a cursor move),
/// then the input line it printed, as runs.
fn zsh_prefix(fixture: &Value) -> StyledText {
	let start = fixture["bar"]["styled"]["start"]
		.as_str()
		.unwrap_or_default();
	let mut input = fixture["input"].as_str().expect("an input line").to_owned();
	// The cursor move over the frame's start (`ESC [ n C`).
	if let Some(rest) = input.strip_prefix("\x1b[")
		&& let Some(at) = rest.find('C')
		&& rest[..at].bytes().all(|b| b.is_ascii_digit())
	{
		input = rest[at + 1..].to_owned();
	}
	let mut prefix = StyledText::parse(start);
	prompt::append(&mut prefix, StyledText::parse(&input));
	prefix
}

#[test]
fn every_preset_draws_its_fixtures_as_zsh_did() {
	let fixtures = fixtures();
	assert!(fixtures.len() >= 9 * 10, "the fixtures are missing");
	let mut failures = Vec::new();
	for (style, case, fixture) in &fixtures {
		let ours = drawn(*style, &fixture["facts"]);
		let mut fixture = fixture.clone();
		if matches!(style, PromptStyle::Classic | PromptStyle::Rainbow | PromptStyle::Agnoster) {
			fixture["style"] = json!("shaped");
		}
		let zsh = zsh_look(&fixture);
		assert!(ours.ephemeral, "{style:?}/{case}: collapsing is the default");
		if ours.look != zsh {
			failures.push(format!("{style:?}/{case}: bar\n  ours: {:?}\n  zsh:  {zsh:?}", ours.look));
		}
		let theirs = zsh_prefix(&fixture);
		if ours.prefix != theirs {
			failures.push(format!(
				"{style:?}/{case}: prefix\n  ours: {:?}\n  zsh:  {:?}",
				ours.prefix.0, theirs.0
			));
		}
		// The shell's blank columns fit the prefix, whatever the status and vi
		// mode.
		let columns = style.prompt_columns().expect("a preset");
		assert_eq!(
			prompt::text_width(&ours.prefix.plain()),
			usize::from(columns),
			"{style:?}/{case}: prefix width"
		);
	}
	assert!(
		failures.is_empty(),
		"{} of {} differ:\n{}",
		failures.len(),
		fixtures.len(),
		failures.join("\n")
	);
}

#[test]
fn the_prompt_columns_and_spacing_follow_the_style() {
	assert_eq!(PromptStyle::Imported.prompt_columns(), None);
	// `❯ `, `╰─ ` (classic's frame corner), agnoster's arrow and a space.
	assert_eq!(PromptStyle::Lean.prompt_columns(), Some(2));
	assert_eq!(PromptStyle::Classic.prompt_columns(), Some(3));
	assert_eq!(PromptStyle::Agnoster.prompt_columns(), Some(2));
	// lean starts each prompt with an empty line, robbyrussell and tern don't.
	let spaced = |style: PromptStyle| drawn(style, &json!({})).spaced;
	assert!(spaced(PromptStyle::Lean));
	assert!(!spaced(PromptStyle::Robbyrussell));
	assert!(!spaced(PromptStyle::Tern));
}

#[test]
fn the_sample_is_the_fixtures_sample_case() {
	let (state, values) = crate::prompt_bar::model::sample();
	for (style, case, fixture) in fixtures() {
		if case != "sample" {
			continue;
		}
		let ours =
			PromptConfig { style, ..PromptConfig::default() }.render(&state, &values, &values.cwd);
		assert_eq!(ours.look, drawn(style, &fixture["facts"]).look, "{style:?}");
	}
}

#[test]
fn the_styles_compute_their_elements_and_a_layout_replaces_the_bars() {
	let lean = PromptStyle::Lean.elements();
	for element in ["os_icon", "dir", "vcs", "kubecontext", "aws", "time", "prompt_char"] {
		assert!(lean.contains(&element), "{element}");
	}
	assert!(PromptStyle::Imported.elements().is_empty());
	let layout = PromptStyle::Lean.default_layout();
	assert_eq!(layout.left, ["os_icon", "dir", "vcs"]);
	assert!(!layout.right.contains(&String::from("prompt_char")));
	// A layout's elements are computed; the bar shows them in its order.
	let config = PromptConfig {
		style: PromptStyle::Lean,
		layout: Some(Layout { left: vec!["time".into(), "dir".into()], right: vec![] }),
		..PromptConfig::default()
	};
	assert_eq!(config.elements(), ["time", "dir"]);
	let (state, values) = crate::prompt_bar::model::sample();
	let BarLook::Styled(bar) = config.render(&state, &values, &values.cwd).look else {
		panic!("lean is styled")
	};
	let left: Vec<String> = bar.left.iter().map(StyledText::plain).collect();
	assert_eq!(left.len(), 2, "{left:?}");
	assert!(left[0].contains("10:42:31") && left[1].contains("termview"), "{left:?}");
	assert!(bar.right.is_empty());
}

#[test]
fn generic_segments_draw_in_each_looks_way() {
	let (state, mut values) = crate::prompt_bar::model::sample();
	values.extra.insert("kubecontext".into(), vec![Generic {
		state:   "default".into(),
		bg:      "magenta".into(),
		fg:      "white".into(),
		icon:    "KUBERNETES_ICON".into(),
		content: "prod/web".into(),
		tone:    "warning".into(),
	}]);
	// lean: the wizard's color for the state, p10k's icon before the text.
	let lean = PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() };
	let BarLook::Styled(bar) = lean.render(&state, &values, &values.cwd).look else {
		panic!("lean is styled")
	};
	let kube = bar
		.right
		.iter()
		.find(|entry| entry.plain().contains("prod/web"))
		.expect("the segment");
	let icon = crate::prompt_bar::icon_glyph("KUBERNETES_ICON").expect("an icon");
	assert!(kube.plain().contains(&format!("{icon} prod/web")), "{:?}", kube.plain());
	assert!(
		kube
			.0
			.iter()
			.any(|run| run.text.contains("prod") && run.fg == Color::Indexed(134))
	);
	// tern: a chip of the element's kind and tone.
	let tern = PromptConfig { style: PromptStyle::Tern, ..PromptConfig::default() };
	let BarLook::Native { right, .. } = tern.render(&state, &values, &values.cwd).look else {
		panic!("tern is native")
	};
	let chip = right
		.iter()
		.find(|s| s.kind == "kubecontext")
		.expect("the chip");
	assert_eq!(chip.tone, Some(crate::prompt_bar::Tone::Warning));
	assert_eq!(chip.spans[0].text, "prod/web");
	// classic: a block on the segment's background, no separator glyphs.
	let classic = PromptConfig { style: PromptStyle::Classic, ..PromptConfig::default() };
	let BarLook::Shaped(bar) = classic.render(&state, &values, &values.cwd).look else {
		panic!("classic is shaped")
	};
	let kube = bar
		.right
		.iter()
		.find(|block| block.text.plain().contains("prod/web"))
		.expect("the block");
	assert_eq!(kube.bg, Color::Indexed(238));
	let all: String = bar
		.left
		.iter()
		.chain(&bar.right)
		.map(|b| b.text.plain())
		.collect();
	assert!(!all.contains(|c| ('\u{e0b0}'..='\u{e0b3}').contains(&c)), "{all:?}");
}

#[test]
fn values_for_another_directory_draw_only_what_holds_there() {
	let (mut state, mut values) = crate::prompt_bar::model::sample();
	state.env.insert("HOME".into(), "/Users/can".into());
	values
		.extra
		.insert("package".into(), vec![Generic { content: "app@1.0".into(), ..Generic::default() }]);
	values
		.extra
		.insert("aws".into(), vec![Generic { content: "prod-acct".into(), ..Generic::default() }]);
	values.cwd_dependent.insert("package".into());
	let config = PromptConfig {
		style: PromptStyle::Lean,
		layout: Some(Layout {
			left:  vec!["dir".into(), "vcs".into(), "package".into()],
			right: vec!["aws".into(), "node_version".into()],
		}),
		..PromptConfig::default()
	};
	let text = |bar: PromptBar| -> String {
		let BarLook::Styled(bar) = bar.look else {
			panic!("lean is styled")
		};
		bar.left
			.iter()
			.chain(&bar.right)
			.map(StyledText::plain)
			.collect()
	};
	let fresh = text(config.render(&state, &values, &values.cwd));
	for part in ["termview", "main", "app@1.0", "prod-acct", "22.11.0"] {
		assert!(fresh.contains(part), "{part} in {fresh:?}");
	}
	// After `cd /tmp/x`, before the values follow: the directory from the
	// screen's, nothing that depends on it, the rest as it was.
	let stale = text(config.render(&state, &values, "/tmp/x"));
	assert!(stale.contains("/tmp/x"), "{stale:?}");
	for part in ["termview", "main", "app@1.0", "22.11.0"] {
		assert!(!stale.contains(part), "{part} in {stale:?}");
	}
	assert!(stale.contains("prod-acct"), "{stale:?}");
	// Under HOME, the directory is drawn from `~`.
	assert!(text(config.render(&state, &values, "/Users/can/src")).contains("~/src"));
}

#[test]
fn explicit_payloads_still_parse_and_the_facts_form_is_gone() {
	let bar = |json: &str| PromptBar::from_json(json).expect("a bar");
	let shaped = bar(
		r#"{"v":1,"shaped":{"prefix":"╭─","left":[{"bg":"236","text":"\u001b[44;31m ~ ","joined":false},{"bg":"fuchsia","text":"x","joined":true}],"right":[],"indent":1,"input":"❯ "}}"#,
	);
	let BarLook::Shaped(look) = &shaped.look else {
		panic!("shaped")
	};
	assert_eq!(look.left[0].bg, Color::Indexed(236));
	assert_eq!(look.left[1].bg, Color::Indexed(13));
	assert!(look.left[1].joined);
	assert_eq!(look.left[0].text.0[0].bg, Color::Default, "a block's text has no background");
	assert_eq!(look.left[0].text.0[0].fg, Color::Indexed(1));
	assert_eq!(shaped.prefix.plain(), "❯ ");
	assert_eq!(shaped.shell_state(), None);
	// A facts payload draws nothing Tern would: it is a native bar without
	// segments.
	let facts = bar(r#"{"v":1,"style":"lean","facts":{"dir":{"root":"~","parts":["x"]}}}"#);
	assert_eq!(facts.look, BarLook::Native { left: vec![], right: vec![] });
}

#[test]
fn a_shell_state_fed_to_a_screen_draws_the_styles_bar_above_the_prompt() {
	let mut s = Screen::new(80, 4);
	s.set_prompt_config(PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() });
	let state = r#"{"status":1,"env":{"HOME":"/home/u"}}"#;
	s.feed(
		format!(
			"\x1b]7;file://h/home/u/src\x07\x1b_npp;s;{state}\x1b\\\x1b]133;A\x07  \x1b]133;B\x07"
		)
		.as_bytes(),
	);
	let bar_row = s.prompt_bar(0);
	let row = bar_row.as_ref().expect("a bar above the prompt");
	assert_eq!(row.state, BarState::Live);
	let BarLook::Styled(styled) = &row.bar.look else {
		panic!("lean is styled")
	};
	let left: String = styled.left.iter().map(StyledText::plain).collect();
	assert!(left.contains("~/src"), "{left:?}");
	assert_eq!(row.bar.prefix.plain(), "❯ ");
	assert_eq!(row.bar.shell_state().map(|s| s.status), Some(1));
}

#[test]
fn a_collapsed_tern_bar_shows_the_styles_transient_prompt() {
	let (mut state, values) = crate::prompt_bar::model::sample();
	let transient = |style: PromptStyle, state: &ShellState| {
		let bar =
			PromptConfig { style, ..PromptConfig::default() }.render(state, &values, &values.cwd);
		bar.transient.expect("a transient prompt")
	};
	// The frame's corner goes; the prompt character in the status's color
	// stays, then the space.
	assert_eq!(PromptStyle::Classic.prompt_columns(), Some(3));
	let failed = transient(PromptStyle::Classic, &state);
	assert_eq!(failed.plain(), "❯ ");
	assert_eq!(failed.0[0].fg, Color::Indexed(196));
	state.status = 0;
	assert_eq!(transient(PromptStyle::Rainbow, &state).0[0].fg, Color::Indexed(76));
	assert_eq!(transient(PromptStyle::Lean, &state).plain(), "❯ ");
	assert_eq!(transient(PromptStyle::Agnoster, &state).plain(), "\u{e0b0} ");
	let starship = transient(PromptStyle::Starship, &state);
	assert_eq!((starship.plain().as_str(), starship.0[0].bold), ("❯ ", true));
	assert_eq!(transient(PromptStyle::Robbyrussell, &state).plain(), "➜ ");
	assert_eq!(transient(PromptStyle::Tern, &state).plain(), "❯ ");
	// In vi command mode, the mode's character.
	state.vi = "normal".into();
	assert_eq!(transient(PromptStyle::Lean, &state).plain(), "❮ ");
	// Every transient prompt fits the columns the shell leaves blank.
	for style in PromptStyle::ALL
		.into_iter()
		.filter(|&s| s != PromptStyle::Imported)
	{
		let width = prompt::text_width(&transient(style, &state).plain());
		assert!(width <= usize::from(style.prompt_columns().expect("a preset")), "{style:?}");
	}
	// With past bars kept, nothing collapses.
	let kept =
		PromptConfig { style: PromptStyle::Classic, collapse: false, ..PromptConfig::default() };
	assert!(!kept.render(&state, &values, &values.cwd).ephemeral);
}
